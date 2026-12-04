-- Copyright (c) 2026 Pagos Cube LLC
-- SPDX-License-Identifier: GPL-3.0-or-later
-- F-009 (REQ-OB-3, REQ-IN-6; PLAN DEC-8): the EVM endpoint reads `Transfer`s of tokens it does not
-- admit apart from its watermark.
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
-- A range is `read` (its observations are recorded with it) or a `gap` (a provider could not
-- answer it, even one block at a time). The stream moves past a gap, which stays open, visible in
-- `other_token_gaps`, until a later read covers it; the endpoint retries open gaps.
--
-- Additive: one table, one view, their guards and grants.

CREATE TABLE other_token_ranges (
    id                 BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    network            TEXT NOT NULL CHECK (network <> ''),
    first_block        BIGINT NOT NULL CHECK (first_block >= 0),
    last_block         BIGINT NOT NULL,
    outcome            TEXT NOT NULL CHECK (outcome IN ('read', 'gap')),
    -- The final point the range was read under, or failed at (REQ-OB-5).
    final_block_number BIGINT NOT NULL,
    final_block_hash   BYTEA NOT NULL CHECK (length(final_block_hash) > 0),
    -- Why a gap is one: the provider's own words (REQ-NX-3).
    reason             TEXT,
    recorded_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (last_block >= first_block),
    CHECK (final_block_number >= last_block),
    CHECK ((outcome = 'gap') = (reason IS NOT NULL AND reason <> ''))
);

CREATE INDEX other_token_ranges_by_network ON other_token_ranges (network, outcome, last_block);

COMMENT ON TABLE other_token_ranges IS
    'REQ-OB-3, REQ-IN-6: the block ranges in which the EVM endpoint read, or failed to read, the '
    '`Transfer`s into the vault of tokens it does not admit. Never part of the watermark. Append-only.';

-- A gap is open until a read range covers it.
CREATE VIEW other_token_gaps AS
    SELECT g.id, g.network, g.first_block, g.last_block, g.reason, g.recorded_at,
           EXISTS (SELECT 1 FROM other_token_ranges r
                   WHERE r.network = g.network AND r.outcome = 'read'
                     AND r.first_block <= g.first_block AND r.last_block >= g.last_block) AS filled
    FROM other_token_ranges g
    WHERE g.outcome = 'gap';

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

REVOKE ALL ON other_token_ranges, other_token_gaps FROM PUBLIC;
GRANT SELECT, INSERT ON other_token_ranges TO bezent_evm_endpoint;
GRANT SELECT ON other_token_gaps TO bezent_evm_endpoint;
