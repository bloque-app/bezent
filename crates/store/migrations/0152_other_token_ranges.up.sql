-- Copyright (c) 2026 Pagos Cube LLC
-- SPDX-License-Identifier: GPL-3.0-or-later
-- F-009 (REQ-OB-3, REQ-IN-6, REQ-ST-6; PLAN DEC-8, DEC-12; GHSA-36gm-47hq-pfx7): the EVM endpoint
-- reads `Transfer`s of tokens it does not admit apart from its watermark.
--
-- The follower's watermark (0018) moves only over ranges whose logs it read, and payout proofs wait
-- for it (F-009 NOTES 13). Its `Transfer` queries now name the admitted origin tokens and the
-- admitted convertibles, so a contract nobody admitted cannot fill a range with logs and stop it.
-- A token that is not admitted still has to be recorded when it reaches the vault: it is an
-- unassociated arrival with an owner, and a refund may name it (REQ-IN-6, REQ-RQ-6). The endpoint
-- reads those with a query of their own and records here how far it read them, apart from
-- `observation_ranges`, so that neither a failed read nor the watermark of this stream ever holds the
-- network's watermark, an arrival of an admitted token, or a proof.
--
-- A range is `read` (its observations are recorded with it), a `gap` (one try at blocks a provider
-- could not answer), `split` (a gap of more than one block that failed again, ended and replaced by
-- a `gap` for each half) or `abandoned` (the gap's tries are spent). The stream moves past a gap.
-- Each later try at it is one more `gap` row with the same blocks, so its tries and its last try are
-- counted, not updated; a try that reads writes a `read` row with exactly the gap's blocks, which
-- fills it. After the endpoint's declared number of tries it writes one `abandoned` row and one
-- `evm_read_anomalies` row, which `ops_observables()` counts, and never tries it again. A gap ends
-- at its first `read`, `split` or `abandoned` row of exactly its blocks, looked up by equality.
--
-- Also here, for the same advisory:
--   * `other_token_ranges` is seeded with one `read` range per EVM origin network, up to its
--     watermark: the endpoint before this migration read every token's transfers to the vault up to
--     there, so the new stream does not read that history again.
--   * `admitted_token_history`: every token ever admitted on a network, kept by a trigger on
--     `admitted_tokens` and seeded from it and from the reserve readings. The endpoint reads the
--     vault's outflows of all of them, so a token no longer admitted still keeps a payout's proof
--     unknown when the vault moved it beside the payout's reference (F-009 NOTES 13, S1).
--   * `evm_read_anomalies`: what the EVM endpoint could read but not use, for the operators.
--   * An index on `observations (network, block_number)` for the endpoint's paired-reference look.
--
-- Additive: three tables, one view, one index on `observations`, their guards and grants, and
-- `ops_observables()` with two more metrics.

CREATE TABLE other_token_ranges (
    id                 BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    network            TEXT NOT NULL CHECK (network <> ''),
    first_block        BIGINT NOT NULL CHECK (first_block >= 0),
    last_block         BIGINT NOT NULL,
    outcome            TEXT NOT NULL CHECK (outcome IN ('read', 'gap', 'split', 'abandoned')),
    -- The final point the range was read under, or failed at (REQ-OB-5).
    final_block_number BIGINT NOT NULL,
    final_block_hash   BYTEA NOT NULL CHECK (length(final_block_hash) > 0),
    -- Why a gap is one, was split, or was given up: the provider's own words (REQ-NX-3).
    reason             TEXT,
    recorded_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (last_block >= first_block),
    CHECK (final_block_number >= last_block),
    CHECK ((outcome <> 'read') = (reason IS NOT NULL AND reason <> ''))
);

-- How far the stream has gone (max(last_block) of a network).
CREATE INDEX other_token_ranges_frontier ON other_token_ranges (network, last_block);
-- A gap is filled by a read of exactly its blocks, and ended by a split or abandoned row of them: all
-- looked up by equality, so the cost of a retry does not grow with the ranges read.
CREATE INDEX other_token_ranges_ends ON other_token_ranges (network, first_block, last_block)
    WHERE outcome IN ('read', 'abandoned', 'split');
-- The endpoint's search for a gap to try again walks the distinct gaps in order of blocks through
-- this index, one probe each, and stops after a bounded number (final review L3).
CREATE INDEX other_token_ranges_gap_tries
    ON other_token_ranges (network, first_block, last_block, recorded_at)
    WHERE outcome = 'gap';

COMMENT ON TABLE other_token_ranges IS
    'REQ-OB-3, REQ-IN-6: the block ranges in which the EVM endpoint read, failed to read (one row '
    'per try), split in halves, or gave up reading the `Transfer`s into the vault of tokens it does '
    'not admit. Never part of the watermark. Append-only.';

-- The endpoint before this migration read every token's transfers to the vault, and the emitter's
-- references, up to its watermark (0018): that history is read. One range per EVM origin network,
-- from its first range read to its watermark, under the final point that range was read at.
INSERT INTO other_token_ranges (network, first_block, last_block, outcome,
                                final_block_number, final_block_hash)
SELECT w.network, s.first_block, w.watermark, 'read', r.final_block_number, r.final_block_hash
FROM observation_watermarks w
JOIN networks n ON n.network = w.network AND n.role = 'origin' AND n.address_format = 'evm'
CROSS JOIN LATERAL (SELECT min(o.first_block) AS first_block FROM observation_ranges o
                    WHERE o.network = w.network AND o.outcome = 'read') s
CROSS JOIN LATERAL (SELECT o.final_block_number, o.final_block_hash FROM observation_ranges o
                    WHERE o.network = w.network AND o.outcome = 'read'
                      AND o.last_block = w.watermark
                    ORDER BY o.id DESC LIMIT 1) r;

-- One row per gap (its blocks): how often it was tried, when last, why, and whether it is filled,
-- given up, or split in halves (each half a gap of its own).
CREATE VIEW other_token_gaps AS
    SELECT g.network, g.first_block, g.last_block,
           count(*) AS tries,
           min(g.recorded_at) AS first_try,
           max(g.recorded_at) AS last_try,
           (array_agg(g.reason ORDER BY g.id DESC))[1] AS reason,
           EXISTS (SELECT 1 FROM other_token_ranges r
                   WHERE r.network = g.network AND r.outcome = 'read'
                     AND r.first_block = g.first_block AND r.last_block = g.last_block) AS filled,
           EXISTS (SELECT 1 FROM other_token_ranges r
                   WHERE r.network = g.network AND r.outcome = 'abandoned'
                     AND r.first_block = g.first_block AND r.last_block = g.last_block) AS abandoned,
           EXISTS (SELECT 1 FROM other_token_ranges r
                   WHERE r.network = g.network AND r.outcome = 'split'
                     AND r.first_block = g.first_block AND r.last_block = g.last_block) AS split
    FROM other_token_ranges g
    WHERE g.outcome = 'gap'
    GROUP BY g.network, g.first_block, g.last_block;

CREATE TRIGGER other_token_ranges_append_only
    BEFORE UPDATE OR DELETE ON other_token_ranges
    FOR EACH ROW EXECUTE FUNCTION refuse_append_only_change('REQ-OB-3');
CREATE TRIGGER other_token_ranges_no_truncate
    BEFORE TRUNCATE ON other_token_ranges
    FOR EACH STATEMENT EXECUTE FUNCTION refuse_append_only_change('REQ-OB-3');
-- 0035, 0049, 0056: a login holding an endpoint role writes only its own networks' rows.
CREATE TRIGGER other_token_ranges_evm_endpoint_guard
    BEFORE INSERT ON other_token_ranges
    FOR EACH ROW EXECUTE FUNCTION evm_endpoint_guard_network();
CREATE TRIGGER other_token_ranges_endpoint_scope
    BEFORE INSERT ON other_token_ranges
    FOR EACH ROW EXECUTE FUNCTION endpoint_guard_scope();

-- Every token ever admitted on a network (S1 of F-009 NOTES 13 for a token since removed). Kept by
-- the store, not the endpoint: the declarations are the migration owner's.
CREATE TABLE admitted_token_history (
    network       TEXT NOT NULL CHECK (network <> ''),
    token         TEXT NOT NULL CHECK (token <> ''),
    -- The asset it was first seen admitted for; NULL when only a reserve reading names it.
    asset         TEXT,
    first_seen_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (network, token)
);

COMMENT ON TABLE admitted_token_history IS
    'GHSA-36gm-47hq-pfx7: every token ever admitted on a network, from admitted_tokens (a trigger) '
    'and, before 0152, the reserve readings. The EVM endpoint reads the vault''s outflows of all of '
    'them. Append-only.';

CREATE FUNCTION admitted_token_history_record() RETURNS trigger
    LANGUAGE plpgsql
    SET search_path = pg_catalog, public, pg_temp
    AS $$
BEGIN
    INSERT INTO admitted_token_history (network, token, asset)
    VALUES (NEW.network, NEW.token, NEW.asset)
    ON CONFLICT (network, token) DO NOTHING;
    RETURN NULL;
END
$$;

CREATE TRIGGER admitted_tokens_history
    AFTER INSERT OR UPDATE ON admitted_tokens
    FOR EACH ROW EXECUTE FUNCTION admitted_token_history_record();

INSERT INTO admitted_token_history (network, token, asset)
SELECT network, token, asset FROM admitted_tokens
ON CONFLICT (network, token) DO NOTHING;
INSERT INTO admitted_token_history (network, token)
SELECT DISTINCT network, subject FROM reserve_readings WHERE kind = 'reserve'
ON CONFLICT (network, token) DO NOTHING;

CREATE TRIGGER admitted_token_history_append_only
    BEFORE UPDATE OR DELETE ON admitted_token_history
    FOR EACH ROW EXECUTE FUNCTION refuse_append_only_change('GHSA-36gm-47hq-pfx7');
CREATE TRIGGER admitted_token_history_no_truncate
    BEFORE TRUNCATE ON admitted_token_history
    FOR EACH STATEMENT EXECUTE FUNCTION refuse_append_only_change('GHSA-36gm-47hq-pfx7');

-- What the EVM endpoint read but could not use, for a person to look at (ops_observables).
CREATE TABLE evm_read_anomalies (
    id          BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    network     TEXT NOT NULL CHECK (network <> ''),
    -- `priority-fee-disagreement`: the pair's two priority fees, clamped, differed by more than the
    -- declared tolerance, so nothing was prepared on that pass (DEC-12). `other-token-gap-abandoned`:
    -- a gap of the other tokens' stream was tried its declared number of times and given up.
    kind        TEXT NOT NULL CHECK (kind IN ('priority-fee-disagreement', 'other-token-gap-abandoned')),
    detail      JSONB NOT NULL DEFAULT '{}'::jsonb,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX evm_read_anomalies_by_network ON evm_read_anomalies (network, recorded_at);

COMMENT ON TABLE evm_read_anomalies IS
    'GHSA-36gm-47hq-pfx7, REQ-ST-6: what the EVM endpoint read and could not use (providers whose '
    'priority fees differ beyond tolerance; an other-token gap given up). Counted by '
    'ops_observables() as evm_read_anomalies_last_hour. Append-only.';

CREATE TRIGGER evm_read_anomalies_append_only
    BEFORE UPDATE OR DELETE ON evm_read_anomalies
    FOR EACH ROW EXECUTE FUNCTION refuse_append_only_change('REQ-ST-6');
CREATE TRIGGER evm_read_anomalies_no_truncate
    BEFORE TRUNCATE ON evm_read_anomalies
    FOR EACH STATEMENT EXECUTE FUNCTION refuse_append_only_change('REQ-ST-6');
CREATE TRIGGER evm_read_anomalies_evm_endpoint_guard
    BEFORE INSERT ON evm_read_anomalies
    FOR EACH ROW EXECUTE FUNCTION evm_endpoint_guard_network();
CREATE TRIGGER evm_read_anomalies_endpoint_scope
    BEFORE INSERT ON evm_read_anomalies
    FOR EACH ROW EXECUTE FUNCTION endpoint_guard_scope();

-- The endpoint looks up the payouts recorded in a block range (paired references); no index had
-- `observations` by block.
CREATE INDEX observations_by_block ON observations (network, block_number);

CREATE OR REPLACE FUNCTION ops_observables()
    RETURNS TABLE (metric TEXT, asset TEXT, network TEXT, direction TEXT, value NUMERIC)
    LANGUAGE sql
    STABLE
    SECURITY DEFINER
    SET search_path = public, pg_temp
    AS $$
WITH nonfinal AS (
    SELECT t.id, t.asset, t.state, t.condition, t.created_at, t.kind AS direction,
           CASE t.kind WHEN 'deposit' THEN t.source_network ELSE t.destination_network END AS network
    FROM transfers t
    WHERE NOT is_terminal_state(t.state)
),
unknown AS (
    SELECT n.id, n.asset, n.network, n.direction, a.attempt,
           min(s.recorded_at) AS since
    FROM nonfinal n
    CROSS JOIN LATERAL unnest(attempts_unproven(n.id)) AS a(attempt)
    JOIN intents i ON i.transfer_id = n.id AND i.attempt = a.attempt
    JOIN signed_transactions s ON s.intent_id = i.id AND s.attempt = a.attempt
    WHERE n.state IN ('Delivering', 'Needs-Review')
    GROUP BY n.id, n.asset, n.network, n.direction, a.attempt
),
latest_evaluation AS (
    SELECT DISTINCT ON (asset) asset, outcome, evaluated_at
    FROM reserve_evaluations
    ORDER BY asset, id DESC
),
latest_reserve AS (
    SELECT DISTINCT ON (r.network, r.subject, r.holder)
           r.network, r.subject, r.amount
    FROM reserve_readings r
    WHERE r.kind = 'reserve'
    ORDER BY r.network, r.subject, r.holder, r.block_number DESC, r.id DESC
)
-- The age of the oldest non-final transfer, per route.
SELECT 'oldest_nonfinal_transfer_age_seconds'::text AS metric,
       asset, network, direction,
       extract(epoch FROM now() - min(created_at))::numeric AS value
FROM nonfinal GROUP BY asset, network, direction
UNION ALL
-- A declared route with nothing in flight reads zero: a silent route is not a missing one.
SELECT 'oldest_nonfinal_transfer_age_seconds', r.asset, r.network, r.direction, 0
FROM routes r
WHERE NOT EXISTS (SELECT 1 FROM nonfinal n
                  WHERE n.asset = r.asset AND n.network IS NOT DISTINCT FROM r.network
                    AND n.direction = r.direction)
UNION ALL
SELECT 'nonfinal_transfers', asset, network, direction, count(*)::numeric
FROM nonfinal GROUP BY asset, network, direction
UNION ALL
SELECT 'unknown_legs', r.asset, r.network, r.direction,
       (SELECT count(*) FROM unknown u
        WHERE u.asset = r.asset AND u.network IS NOT DISTINCT FROM r.network
          AND u.direction = r.direction)::numeric
FROM routes r
UNION ALL
SELECT 'unknown_legs_oldest_age_seconds', r.asset, r.network, r.direction,
       coalesce((SELECT extract(epoch FROM now() - min(u.since)) FROM unknown u
                 WHERE u.asset = r.asset AND u.network IS NOT DISTINCT FROM r.network
                   AND u.direction = r.direction), 0)::numeric
FROM routes r
UNION ALL
-- Observer lag, estimated (see above): NULL when the network has never recorded a final head.
SELECT 'observer_lag_estimate_seconds', NULL, n.network, NULL,
       CASE WHEN h.block_time IS NULL THEN NULL
            ELSE greatest(0, extract(epoch FROM now() - h.block_time) - n.finality_seconds)::numeric
       END
FROM networks n
LEFT JOIN LATERAL (SELECT f.block_time FROM final_heads f WHERE f.network = n.network
                    ORDER BY f.block_number DESC LIMIT 1) h ON true
UNION ALL
SELECT 'open_gaps', NULL, n.network, NULL,
       (SELECT count(*) FROM observation_gaps g WHERE g.network = n.network AND NOT g.filled)::numeric
FROM networks n
UNION ALL
-- The reserve equation: 0 holds, 1 diverges, 2 could not be made or cannot see (amendment 0028);
-- and how long ago it was made. The latest evaluation is the latest by id (0142).
SELECT 'reserve_equation_outcome', asset, NULL, NULL,
       CASE outcome WHEN 'holds' THEN 0 WHEN 'diverges' THEN 1 ELSE 2 END::numeric
FROM latest_evaluation
UNION ALL
SELECT 'reserve_equation_age_seconds', asset, NULL, NULL,
       extract(epoch FROM now() - evaluated_at)::numeric
FROM latest_evaluation
UNION ALL
-- Reserve per network, in the origin token's minor units, from the latest reading of each holder.
-- NULL when a reading is unknown.
SELECT 'reserve_amount', a.asset, r.network, NULL,
       CASE WHEN bool_or(r.amount IS NULL) THEN NULL ELSE sum(r.amount) END
FROM latest_reserve r
JOIN admitted_tokens a ON a.network = r.network AND a.token = r.subject
GROUP BY a.asset, r.network
UNION ALL
-- Transfers held for a fee position that cannot pay (CND-FeeShort), the proxy for REQ-ST-6's fee
-- positions until a balance is read.
SELECT 'fee_short_transfers', asset, network, direction, count(*)::numeric
FROM nonfinal WHERE condition = 'CND-FeeShort' GROUP BY asset, network, direction
UNION ALL
-- Fee positions (REQ-ST-6, AC-H3.1; migration 0110): the native balance of the network's delivery
-- account at the latest final head an endpoint recorded it at, in the network's smallest unit,
-- exact. One row per declared network. NULL (unknown, never zero) when no endpoint has recorded a
-- reading or the latest one could not be read; the age is NULL only when none was ever recorded.
SELECT 'fee_position_amount', NULL, n.network, NULL, f.amount
FROM networks n
LEFT JOIN LATERAL (SELECT r.amount FROM fee_position_readings r WHERE r.network = n.network
                    ORDER BY r.block_number DESC, r.id DESC LIMIT 1) f ON true
UNION ALL
SELECT 'fee_position_age_seconds', NULL, n.network, NULL,
       extract(epoch FROM now() - f.recorded_at)::numeric
FROM networks n
LEFT JOIN LATERAL (SELECT r.recorded_at FROM fee_position_readings r WHERE r.network = n.network
                    ORDER BY r.block_number DESC, r.id DESC LIMIT 1) f ON true
UNION ALL
-- Undelivered notifications (REQ-ST-5): pending, and dead (retries spent).
SELECT 'undelivered_notifications', NULL, NULL, NULL,
       (SELECT count(*) FROM webhook_deliveries WHERE state = 'pending')::numeric
UNION ALL
SELECT 'undelivered_notifications_oldest_age_seconds', NULL, NULL, NULL,
       coalesce((SELECT extract(epoch FROM now() - min(created_at)) FROM webhook_deliveries
                 WHERE state = 'pending'), 0)::numeric
UNION ALL
SELECT 'dead_notifications', NULL, NULL, NULL,
       (SELECT count(*) FROM webhook_deliveries WHERE state = 'dead')::numeric
UNION ALL
-- Arrivals in CND-Unassociated, with the age of the oldest.
SELECT 'unassociated_arrivals', admitted_for, network, NULL, count(*)::numeric
FROM unassociated_arrivals GROUP BY admitted_for, network
UNION ALL
SELECT 'unassociated_arrivals_oldest_age_seconds', admitted_for, network, NULL,
       extract(epoch FROM now() - min(final_at))::numeric
FROM unassociated_arrivals GROUP BY admitted_for, network
UNION ALL
-- Reviews open (the operations function's service level, REQ-RV-1) and pauses in force.
SELECT 'reviews_open', NULL, NULL, NULL, (SELECT count(*) FROM reviews)::numeric
UNION ALL
SELECT 'reviews_oldest_age_seconds', NULL, NULL, NULL,
       coalesce((SELECT extract(epoch FROM now() - min(entered_at)) FROM reviews), 0)::numeric
UNION ALL
-- Pauses (kind `pause`) and holds (kind `hold`, amendment 0028) apart: a hold lifts itself and pages
-- through the core's `reserve-blind` once it outlasts its bound, so an alarm on pauses_in_force
-- never pages for one.
SELECT 'pauses_in_force', NULL, NULL, NULL,
       (SELECT count(*) FROM pauses WHERE kind = 'pause')::numeric
UNION ALL
SELECT 'holds_in_force', NULL, NULL, NULL,
       (SELECT count(*) FROM pauses WHERE kind = 'hold')::numeric
UNION ALL
-- How long the oldest hold of each held asset has stood, by the evaluation it began at.
SELECT 'hold_age_seconds', p.asset, NULL, NULL,
       extract(epoch FROM now() - v.evaluated_at)::numeric
FROM pauses p JOIN reserve_evaluations v ON v.id = p.evaluation_id
WHERE p.kind = 'hold'
UNION ALL
-- 0152 (GHSA-36gm-47hq-pfx7): per EVM origin network, what its endpoint recorded as a read anomaly
-- in the trailing hour (`evm_read_anomalies`: a pass on which its two providers' priority fees
-- differed beyond the declared tolerance, so nothing was prepared; a gap of the other tokens'
-- stream given up after its tries). Zero is a real value; above zero pages.
SELECT 'evm_read_anomalies_last_hour', NULL, n.network, NULL,
       (SELECT count(*) FROM evm_read_anomalies a
        WHERE a.network = n.network AND a.recorded_at > now() - interval '1 hour')::numeric
FROM networks n WHERE n.role = 'origin' AND n.address_format = 'evm'
UNION ALL
-- 0152: the other tokens' stream's gaps still being tried (neither filled, given up nor split).
SELECT 'other_token_open_gaps', NULL, n.network, NULL,
       (SELECT count(*) FROM other_token_gaps g
        WHERE g.network = n.network AND NOT g.filled AND NOT g.abandoned AND NOT g.split)::numeric
FROM networks n WHERE n.role = 'origin' AND n.address_format = 'evm'
UNION ALL
-- 0152 (final review M1): how many blocks the other tokens' stream is behind the watermark (the
-- watermark less the last block of its last range, read, a gap or given up; before its first
-- range, less the block before the first one the watermark read). NULL when the network has no
-- watermark. A stream that has stopped grows it by every final block.
SELECT 'other_token_lag_blocks', NULL, n.network, NULL,
       (SELECT greatest(0, w.watermark - coalesce(
                   (SELECT max(o.last_block) FROM other_token_ranges o
                    WHERE o.network = n.network),
                   (SELECT min(r.first_block) - 1 FROM observation_ranges r
                    WHERE r.network = n.network AND r.outcome = 'read')))
        FROM observation_watermarks w WHERE w.network = n.network)::numeric
FROM networks n WHERE n.role = 'origin' AND n.address_format = 'evm'
$$;

COMMENT ON FUNCTION ops_observables() IS
    'REQ-ST-6, AC-H3.1: the continuously observable quantities, one row per metric and subject. '
    'Counts, ages, outcomes, reserve amounts and fee positions only; no row of any table. A fee '
    'position is the delivery account''s native balance (0110); fee_short_transfers stays as the '
    'transfers it already held. pauses_in_force counts pauses only, holds_in_force and '
    'hold_age_seconds the reserve check''s holds (0142); evm_read_anomalies_last_hour, '
    'other_token_open_gaps and other_token_lag_blocks the EVM endpoint''s read anomalies, open '
    'other-token gaps and how far its other-token stream is behind its watermark (0152). '
    'NULL value = not known.';

REVOKE ALL ON other_token_ranges, other_token_gaps, admitted_token_history, evm_read_anomalies
    FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION admitted_token_history_record() FROM PUBLIC;
GRANT SELECT, INSERT ON other_token_ranges TO bezent_evm_endpoint;
GRANT SELECT ON other_token_gaps TO bezent_evm_endpoint;
GRANT SELECT ON admitted_token_history TO bezent_evm_endpoint;
GRANT SELECT, INSERT ON evm_read_anomalies TO bezent_evm_endpoint;
