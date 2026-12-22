-- SPDX-License-Identifier: GPL-3.0-or-later
-- Store guards behind three rules that one service's code held alone (internal audit,
-- 4 Dec 2026). Each is a second line: the service still checks first, and the store refuses what a
-- service login writes past it. The owner (migrations, drills, restores) is not held to them. Each
-- trigger is named to fire after the guards its table already has (BEFORE triggers fire in name
-- order), so a refusal one of those makes (a writer's scope, a destination) is still that one's.
--
--   * A withdrawal is its redemption's (REQ-OT-1, REQ-OT-2, REQ-RQ-7, INV-7). A withdrawal written by
--     any login but the owner, and any change to what it rests on, must name, at its source
--     coordinate, an executed observation of kind `redemption` on the issuing network whose
--     redeemer (`sender`), on-chain reference, payout address (`detail.payout.address`) and backend
--     (`detail.backend`, an `evm` chain id mapped to a declared network by `networks.backend`) are
--     the withdrawal's redeemer, on-chain reference, destination and destination network; whose
--     token is the issuing asset of the withdrawal's asset; and whose amount, scaled from the asset
--     to the destination network's admitted token, is the withdrawal's. This is what the core
--     derives from the redemption (`withdrawals_from_redemptions`), as a mint order is pinned to its
--     arrival (0049, 0050). The payout order guard (0049) already pins the amount and token at the
--     order; this pins the destination at the withdrawal, where it was taken on trust.
--   * A proof of non-execution rests on recorded chain facts (REQ-NX-1, REQ-NX-2, INV-8). For every
--     login but the owner, a proof is refused unless its final point is a recorded final head of its
--     network, and, when it names a block `at`, no final head contradicts that block. It is refused
--     when its signed transaction has an executed inclusion recorded on that network (an observation
--     at position kind `transaction` naming it, not withdrawn), and when its delivery's on-chain
--     reference is recorded on that network in a mint, refund mint or payout leg not withdrawn: the
--     same evidence each endpoint already refuses to prove past (the Kreivo endpoint's single-use
--     check, the EVM endpoint's `disagrees`, the sidecar driver's `include` check). This narrows the
--     forgery of a proof by the endpoint's own login (audit item 2); it does not close it. That
--     login also writes the `final_heads` and `observation_outcomes` this check reads, so it can
--     still win a race against its own prover by two paths: a self-recorded final head at a
--     future height, and a self-recorded `withdrawn` outcome on an inclusion. Only the first leaves a
--     head conflict as a trace (the forged head blocks the honest head at that height). The second
--     leaves none: the honest observer's insert is `ON CONFLICT DO NOTHING` and writes its `final`
--     outcome only for a new observation, so what remains is a `withdrawn` outcome with no recorded
--     head behind it, which the follow-up below would refuse. A full close needs a second chain
--     witness, outside this trust model.
--     Follow-up, not done here: refuse a `withdrawn` outcome unless a recorded final head at that
--     height carries another hash. Items 1 (withdrawals) and 3 (intake) are closed for the core and
--     ingress logins.
--   * A request's time and limits are the store's (REQ-LM-1, REQ-LM-2, REQ-CV-2). A transfer inserted
--     by any login but the owner takes `created_at` from the store's clock (`now()`), whatever the
--     insert says: the route's window (route_window_used(), 0150) counts by it. A deposit accepted
--     from Received by any login but the owner must be within its route's minimum, venue minimum
--     and maximum, and its route's window must hold it (what the window has used, itself included,
--     at most the window's limit), under the route's lock (route_usage_locked()). A conversion
--     output a login but the owner records for a deposit must be within the same per-transfer
--     limits, and the window must hold it in place of the deposit's own amount, as the ingress
--     checks it (`decide_conversion`).
--
-- Writers that pass, checked: the core's withdrawal from a redemption (`withdrawal_from`), its
-- directed deposits and returns, and its refunds (none is a deposit accepted from Received, none sets
-- `created_at`); the ingress's deposit, refund and conversion requests (it checks the same limits
-- first, under the same lock, and sets no `created_at`); the Kreivo and EVM endpoints' proofs (each
-- records the final head before the proof, in the same or an earlier transaction, and proves no
-- signed transaction with an inclusion recorded or whose reference is used); the sidecar's test
-- driver (it finalises the head first and refuses to prove an included delivery); the operator's
-- release of a directed arrival (a refund, in Received); the migration owner, as ever.

-- ---------------------------------------------------------------------------------------------
-- A withdrawal is its redemption's.

CREATE FUNCTION transfers_withdrawal_from_redemption() RETURNS trigger
    LANGUAGE plpgsql
    SECURITY DEFINER
    SET search_path = pg_catalog, public, pg_temp
    AS $$
DECLARE
    owner_oid OID;
    ob        RECORD;
    ob_backend TEXT;
    expected  NUMERIC;
BEGIN
    SELECT relowner INTO owner_oid FROM pg_class WHERE oid = TG_RELID;
    IF pg_has_role(session_user, owner_oid, 'USAGE') THEN
        RETURN NEW;
    END IF;
    IF TG_OP = 'UPDATE'
       AND ROW(NEW.kind, NEW.source_network, NEW.source_block_number, NEW.source_block_hash,
               NEW.source_position_kind, NEW.source_position_index, NEW.redeemer,
               NEW.on_chain_reference, NEW.destination, NEW.destination_network, NEW.asset,
               NEW.amount)
           IS NOT DISTINCT FROM
           ROW(OLD.kind, OLD.source_network, OLD.source_block_number, OLD.source_block_hash,
               OLD.source_position_kind, OLD.source_position_index, OLD.redeemer,
               OLD.on_chain_reference, OLD.destination, OLD.destination_network, OLD.asset,
               OLD.amount) THEN
        RETURN NEW;
    END IF;

    SELECT o.network, o.token, o.amount, o.sender, o.on_chain_reference, o.detail
    INTO ob
    FROM observations o
    JOIN networks n ON n.network = o.network AND n.role = 'issuing'
    WHERE o.network = NEW.source_network AND o.block_number = NEW.source_block_number
      AND o.block_hash = NEW.source_block_hash AND o.position_kind = NEW.source_position_kind
      AND o.position_index = NEW.source_position_index
      AND o.kind = 'redemption' AND o.executed;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'withdrawal % refused: its source is not an executed redemption observed on the issuing network; a withdrawal is funded by a redemption, and only by one (REQ-OT-1, REQ-RQ-7, INV-7)',
            NEW.bridge_reference
            USING ERRCODE = 'BZ001';
    END IF;

    IF NEW.redeemer IS NULL OR ob.sender IS NULL OR NEW.redeemer IS DISTINCT FROM ob.sender
       OR NEW.on_chain_reference IS NULL
       OR NEW.on_chain_reference IS DISTINCT FROM ob.on_chain_reference THEN
        RAISE EXCEPTION 'withdrawal % refused: its redeemer and on-chain reference are not its redemption''s (REQ-OT-2, REQ-ID-3, REQ-RQ-7)',
            NEW.bridge_reference
            USING ERRCODE = 'BZ001';
    END IF;

    IF jsonb_typeof(ob.detail -> 'payout' -> 'address') IS DISTINCT FROM 'string'
       OR NEW.destination IS DISTINCT FROM (ob.detail -> 'payout' ->> 'address') THEN
        RAISE EXCEPTION 'withdrawal % refused: its destination is not the payout address its redemption names (REQ-OT-1, REQ-RQ-9, REQ-RQ-7, INV-7)',
            NEW.bridge_reference
            USING ERRCODE = 'BZ001';
    END IF;

    IF ob.detail -> 'backend' ->> 'kind' IS DISTINCT FROM 'evm'
       OR jsonb_typeof(ob.detail -> 'backend' -> 'chain_id') IS DISTINCT FROM 'number' THEN
        ob_backend := NULL;
    ELSE
        ob_backend := 'evm:' || (ob.detail -> 'backend' ->> 'chain_id');
    END IF;
    IF ob_backend IS NULL
       OR NOT EXISTS (SELECT 1 FROM networks n
                      WHERE n.network = NEW.destination_network AND n.role = 'origin'
                        AND n.backend = ob_backend) THEN
        RAISE EXCEPTION 'withdrawal % refused: its destination network is not the one its redemption''s backend is declared as (REQ-OT-1, REQ-RQ-9, REQ-RQ-7, INV-7)',
            NEW.bridge_reference
            USING ERRCODE = 'BZ001';
    END IF;

    SELECT ob.amount * power(10::numeric, k.precision - a.precision)
    INTO expected
    FROM assets a JOIN admitted_tokens k ON k.asset = a.asset
    WHERE a.asset = NEW.asset AND a.issuing_asset = ob.token
      AND k.network = NEW.destination_network AND k.precision >= a.precision;
    IF expected IS NULL OR NEW.amount IS DISTINCT FROM expected THEN
        RAISE EXCEPTION 'withdrawal % refused: its asset and amount (%) are not its redemption''s (%), scaled to the destination''s admitted token (REQ-OT-1, REQ-AS-2, INV-7, INV-11)',
            NEW.bridge_reference, NEW.amount, expected
            USING ERRCODE = 'BZ001';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER transfers_withdrawal_from_redemption
    BEFORE INSERT OR UPDATE OF kind, source_network, source_block_number, source_block_hash,
        source_position_kind, source_position_index, redeemer, on_chain_reference, destination,
        destination_network, asset, amount
    ON transfers
    FOR EACH ROW WHEN (NEW.kind = 'withdrawal')
    EXECUTE FUNCTION transfers_withdrawal_from_redemption();

-- ---------------------------------------------------------------------------------------------
-- A proof of non-execution rests on recorded chain facts.

CREATE FUNCTION non_execution_proofs_rest_on_chain_facts() RETURNS trigger
    LANGUAGE plpgsql
    SECURITY DEFINER
    SET search_path = pg_catalog, public, pg_temp
    AS $$
DECLARE
    owner_oid OID;
    reference BYTEA;
BEGIN
    SELECT relowner INTO owner_oid FROM pg_class WHERE oid = TG_RELID;
    IF pg_has_role(session_user, owner_oid, 'USAGE') THEN
        RETURN NEW;
    END IF;

    IF NOT EXISTS (SELECT 1 FROM final_heads h
                   WHERE h.network = NEW.network AND h.block_number = NEW.final_block_number
                     AND h.block_hash = NEW.final_block_hash) THEN
        RAISE EXCEPTION 'proof for signed transaction % refused: its final point (%, block %) is not a recorded final head of %; a proof rests on final chain data (REQ-NX-1, REQ-NX-2, INV-8)',
            NEW.signed_transaction_id, NEW.network, NEW.final_block_number, NEW.network
            USING ERRCODE = 'BZ001';
    END IF;
    IF NEW.at_block_number IS NOT NULL
       AND EXISTS (SELECT 1 FROM final_heads h
                   WHERE h.network = NEW.network AND h.block_number = NEW.at_block_number
                     AND h.block_hash IS DISTINCT FROM NEW.at_block_hash) THEN
        RAISE EXCEPTION 'proof for signed transaction % refused: the block it names (%, block %) is not the final one at that height (REQ-NX-1, REQ-NX-2, INV-8)',
            NEW.signed_transaction_id, NEW.network, NEW.at_block_number
            USING ERRCODE = 'BZ001';
    END IF;

    IF EXISTS (SELECT 1 FROM observations o
               LEFT JOIN observation_outcomes x ON x.observation_id = o.id
               WHERE o.network = NEW.network AND o.position_kind = 'transaction'
                 AND o.detail ->> 'signed_transaction' = NEW.signed_transaction_id::text
                 AND o.executed
                 AND x.outcome IS DISTINCT FROM 'withdrawn') THEN
        RAISE EXCEPTION 'proof for signed transaction % refused: an executed inclusion of it is recorded on %; an executed transaction is never proven not executed (REQ-NX-1, INV-8)',
            NEW.signed_transaction_id, NEW.network
            USING ERRCODE = 'BZ001';
    END IF;

    SELECT i.on_chain_reference INTO reference
    FROM signed_transactions st JOIN intents i ON i.id = st.intent_id
    WHERE st.id = NEW.signed_transaction_id;
    IF reference IS NOT NULL
       AND EXISTS (SELECT 1 FROM observations o
                   LEFT JOIN observation_outcomes x ON x.observation_id = o.id
                   WHERE o.network = NEW.network AND o.on_chain_reference = reference
                     AND o.kind IN ('mint', 'refund_mint', 'payout_leg')
                     AND x.outcome IS DISTINCT FROM 'withdrawn') THEN
        RAISE EXCEPTION 'proof for signed transaction % refused: its delivery''s on-chain reference is recorded on % as delivered; a delivery on chain is never proven not executed (REQ-NX-1, INV-8)',
            NEW.signed_transaction_id, NEW.network
            USING ERRCODE = 'BZ001';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER non_execution_proofs_rest_on_chain_facts
    BEFORE INSERT ON non_execution_proofs
    FOR EACH ROW EXECUTE FUNCTION non_execution_proofs_rest_on_chain_facts();

-- ---------------------------------------------------------------------------------------------
-- A request's time and limits are the store's.

CREATE FUNCTION transfers_created_now() RETURNS trigger
    LANGUAGE plpgsql
    SECURITY DEFINER
    SET search_path = pg_catalog, public, pg_temp
    AS $$
DECLARE
    owner_oid OID;
BEGIN
    SELECT relowner INTO owner_oid FROM pg_class WHERE oid = TG_RELID;
    IF NOT pg_has_role(session_user, owner_oid, 'USAGE') THEN
        NEW.created_at := now();
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER transfers_created_now
    BEFORE INSERT ON transfers
    FOR EACH ROW EXECUTE FUNCTION transfers_created_now();

-- Whether `p_amount` is outside the per-transfer limits of route (`p_asset`, `p_network`,
-- 'deposit'): the named error it is outside them with, else NULL. A route not declared is
-- ERR-UnknownRoute.
CREATE FUNCTION deposit_route_limit_refusal(p_asset TEXT, p_network TEXT, p_amount NUMERIC)
    RETURNS TEXT
    LANGUAGE sql STABLE
    SET search_path = pg_catalog, public, pg_temp
    AS $$
    SELECT CASE
        WHEN r.asset IS NULL THEN 'ERR-UnknownRoute'
        WHEN p_amount IS NULL OR p_amount > r.maximum THEN 'ERR-AboveMaximum'
        WHEN p_amount < r.minimum OR p_amount < r.venue_minimum THEN 'ERR-BelowMinimum'
    END
    FROM (SELECT 1) one
    LEFT JOIN routes r
      ON r.asset = p_asset AND r.network = p_network AND r.direction = 'deposit'
$$;

CREATE FUNCTION transitions_route_limits() RETURNS trigger
    LANGUAGE plpgsql
    SECURITY DEFINER
    SET search_path = pg_catalog, public, pg_temp
    AS $$
DECLARE
    owner_oid OID;
    t         transfers%ROWTYPE;
    r         routes%ROWTYPE;
    why       TEXT;
    used      NUMERIC;
BEGIN
    SELECT relowner INTO owner_oid FROM pg_class WHERE oid = 'public.transfers'::regclass;
    IF pg_has_role(session_user, owner_oid, 'USAGE') THEN
        RETURN NEW;
    END IF;
    SELECT * INTO t FROM transfers WHERE id = NEW.transfer_id;
    IF NOT FOUND OR t.kind <> 'deposit' THEN
        RETURN NEW;
    END IF;
    why := deposit_route_limit_refusal(t.asset, t.source_network, t.amount);
    IF why IS NOT NULL THEN
        RAISE EXCEPTION 'deposit % refused: its amount % is outside its route''s limits (%, REQ-LM-1, REQ-LM-2)',
            t.bridge_reference, t.amount, why
            USING ERRCODE = 'BZ001';
    END IF;
    SELECT * INTO r FROM routes
    WHERE asset = t.asset AND network = t.source_network AND direction = 'deposit';
    -- Under the route's lock, as the ingress reads it; the deposit, in Received with its
    -- created_at the store's, is counted in what the window has used.
    SELECT u.used::numeric INTO used
    FROM route_usage_locked(t.asset, t.source_network, 'deposit', r.window_seconds) u;
    IF used IS NULL OR used > r.window_limit THEN
        RAISE EXCEPTION 'deposit % refused: its route''s window has used % of %, itself included (ERR-WindowExceeded, REQ-LM-1)',
            t.bridge_reference, used, r.window_limit
            USING ERRCODE = 'BZ001';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER transitions_route_limits
    BEFORE INSERT ON transitions
    FOR EACH ROW WHEN (NEW.from_state = 'Received' AND NEW.to_state = 'Accepted')
    EXECUTE FUNCTION transitions_route_limits();

CREATE FUNCTION deposit_conversions_route_limits() RETURNS trigger
    LANGUAGE plpgsql
    SECURITY DEFINER
    SET search_path = pg_catalog, public, pg_temp
    AS $$
DECLARE
    owner_oid OID;
    t         transfers%ROWTYPE;
    r         routes%ROWTYPE;
    why       TEXT;
    used      NUMERIC;
    own       NUMERIC;
BEGIN
    SELECT relowner INTO owner_oid FROM pg_class WHERE oid = 'public.transfers'::regclass;
    IF pg_has_role(session_user, owner_oid, 'USAGE') THEN
        RETURN NEW;
    END IF;
    SELECT * INTO t FROM transfers WHERE id = NEW.transfer_id;
    why := deposit_route_limit_refusal(t.asset, NEW.output_network, NEW.output_amount);
    IF why IS NOT NULL THEN
        RAISE EXCEPTION 'conversion of deposit % refused: the output''s amount % is outside its route''s limits (%, REQ-CV-2, REQ-LM-1, REQ-LM-2)',
            t.bridge_reference, NEW.output_amount, why
            USING ERRCODE = 'BZ001';
    END IF;
    SELECT * INTO r FROM routes
    WHERE asset = t.asset AND network = NEW.output_network AND direction = 'deposit';
    SELECT u.used::numeric INTO used
    FROM route_usage_locked(t.asset, NEW.output_network, 'deposit', r.window_seconds) u;
    -- The deposit's own amount stands in what the window has used while it is in the window; the
    -- output's replaces it (as `decide_conversion` counts it).
    own := CASE WHEN t.created_at > now() - make_interval(secs => r.window_seconds)
                     AND t.state NOT IN ('Refused', 'Expired', 'Withdrawn')
                THEN t.amount ELSE 0 END;
    IF used IS NULL OR used - own < 0 OR used - own + NEW.output_amount > r.window_limit THEN
        RAISE EXCEPTION 'conversion of deposit % refused: its route''s window has used % of %, and the output (%) does not fit in place of the deposit''s own amount (ERR-WindowExceeded, REQ-CV-2, REQ-LM-1)',
            t.bridge_reference, used, r.window_limit, NEW.output_amount
            USING ERRCODE = 'BZ001';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER deposit_conversions_route_limits
    BEFORE INSERT ON deposit_conversions
    FOR EACH ROW EXECUTE FUNCTION deposit_conversions_route_limits();

-- ---------------------------------------------------------------------------------------------
-- Grants. None of these is PUBLIC's or any role's: the trigger functions fire without an EXECUTE
-- grant, and deposit_route_limit_refusal() runs inside the definers only.

REVOKE EXECUTE ON FUNCTION
    transfers_withdrawal_from_redemption(),
    non_execution_proofs_rest_on_chain_facts(),
    transfers_created_now(),
    deposit_route_limit_refusal(TEXT, TEXT, NUMERIC),
    transitions_route_limits(),
    deposit_conversions_route_limits()
FROM PUBLIC;
