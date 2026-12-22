-- Copyright (c) 2026 Pagos Cube LLC
-- SPDX-License-Identifier: GPL-3.0-or-later
-- Reversal for tests only (T-001-03): the store guards of 0153 (a withdrawal's redemption, a
-- proof's chain facts, a request's time and route limits), removed.
DROP TRIGGER deposit_conversions_route_limits ON deposit_conversions;
DROP FUNCTION deposit_conversions_route_limits();
DROP TRIGGER transitions_route_limits ON transitions;
DROP FUNCTION transitions_route_limits();
DROP FUNCTION deposit_route_limit_refusal(TEXT, TEXT, NUMERIC);
DROP TRIGGER transfers_created_now ON transfers;
DROP FUNCTION transfers_created_now();
DROP TRIGGER non_execution_proofs_rest_on_chain_facts ON non_execution_proofs;
DROP FUNCTION non_execution_proofs_rest_on_chain_facts();
DROP TRIGGER transfers_withdrawal_from_redemption ON transfers;
DROP FUNCTION transfers_withdrawal_from_redemption();
