-- SPDX-License-Identifier: GPL-3.0-or-later
-- `ops_observables()` says how long work has been waiting for its signature (`REQ-ST-6`): two ages
-- per route over the transfers in `Source-Final`. `unsigned_work_age_seconds` is over those holding
-- no condition, from the last time each was recorded there; `source_final_total_age_seconds` is over
-- all of them, from the first time. Both read `transitions` by transfer and never the event log,
-- which has no index for it. Every other row of the function is 0152's.
-- Additive: the function alone; no change to any table, row or grant.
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
),
-- 0158: every transfer in Source-Final, with when it first got there and when it was last recorded
-- there, by bezent's own record times: each transition into the state, and the creation of a
-- transfer born in it (a directed deposit, REQ-IN-10: no transition made it). It was born where
-- its first transition starts from, or where it is when it has none.
source_final AS (
    SELECT n.asset, n.network, n.direction, n.condition,
           least(b.created_there, e.first_entry) AS first_at,
           greatest(b.created_there, e.last_entry) AS last_at
    FROM nonfinal n
    CROSS JOIN LATERAL (SELECT min(x.seen_at) AS first_entry, max(x.seen_at) AS last_entry
                        FROM transitions x
                        WHERE x.transfer_id = n.id AND x.to_state = 'Source-Final') e
    CROSS JOIN LATERAL (
        SELECT CASE WHEN coalesce((SELECT x.from_state FROM transitions x
                                   WHERE x.transfer_id = n.id ORDER BY x.id LIMIT 1),
                                  n.state) = 'Source-Final'
                    THEN n.created_at END AS created_there) b
    WHERE n.state = 'Source-Final'
),
-- 0158: the two ages per route. A time that is not known makes the route's age NULL, never younger.
waiting AS (
    SELECT 'unsigned_work_age_seconds'::text AS metric, asset, network, direction,
           CASE WHEN bool_and(last_at IS NOT NULL)
                THEN extract(epoch FROM now() - min(last_at))::numeric END AS value
    FROM source_final WHERE condition IS NULL GROUP BY asset, network, direction
    UNION ALL
    SELECT 'source_final_total_age_seconds', asset, network, direction,
           CASE WHEN bool_and(first_at IS NOT NULL)
                THEN extract(epoch FROM now() - min(first_at))::numeric END
    FROM source_final GROUP BY asset, network, direction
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
UNION ALL
-- 0158: how long work has been waiting for its signature, per route: over the transfers in
-- Source-Final holding no condition, the age of the oldest since it was last recorded there (a
-- lifted hold starts the count again); and over all of them, held or not, since it first got there.
SELECT metric, asset, network, direction, value FROM waiting
UNION ALL
-- A declared route with nothing waiting reads zero.
SELECT m.metric, r.asset, r.network, r.direction, 0
FROM routes r
CROSS JOIN (VALUES ('unsigned_work_age_seconds'), ('source_final_total_age_seconds')) AS m(metric)
WHERE NOT EXISTS (SELECT 1 FROM waiting w
                  WHERE w.metric = m.metric AND w.asset = r.asset
                    AND w.network IS NOT DISTINCT FROM r.network AND w.direction = r.direction)
$$;

COMMENT ON FUNCTION ops_observables() IS
    'REQ-ST-6, AC-H3.1: the continuously observable quantities, one row per metric and subject. '
    'Counts, ages, outcomes, reserve amounts and fee positions only; no row of any table. A fee '
    'position is the delivery account''s native balance (0110); fee_short_transfers stays as the '
    'transfers it already held. pauses_in_force counts pauses only, holds_in_force and '
    'hold_age_seconds the reserve check''s holds (0142); evm_read_anomalies_last_hour, '
    'other_token_open_gaps and other_token_lag_blocks the EVM endpoint''s read anomalies, open '
    'other-token gaps and how far its other-token stream is behind its watermark (0152). '
    'unsigned_work_age_seconds (per route) the age of the oldest transfer in Source-Final holding '
    'no condition, since it was last recorded there; source_final_total_age_seconds the age of the '
    'oldest in Source-Final, held or not, since it first got there (0158). '
    'NULL value = not known.';
