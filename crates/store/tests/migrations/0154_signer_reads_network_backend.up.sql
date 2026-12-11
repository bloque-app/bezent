-- SPDX-License-Identifier: GPL-3.0-or-later
-- At start-up the signer holds its keys' environment to the networks the store declares
-- (REQ-KY-6, AC-I4.2, bezent_store::environment::production_networks), reading `networks` with its
-- own login. Since #167 that check also reads `backend`, so a row named for a test network but
-- standing for another chain counts as production. Migration 0055 gave the signer's role
-- `network` alone, so against a store with the grants the release means, the v0.5.3 signer stopped
-- at start-up with "permission denied for table networks" (production, 2026-12-11). The tests did
-- not show it, as with 0055: they ran the check with the owner's login, not the role's.
--
-- The one more column that check reads, and nothing else (REQ-AR-3).

GRANT SELECT (backend) ON networks TO bezent_signer;
