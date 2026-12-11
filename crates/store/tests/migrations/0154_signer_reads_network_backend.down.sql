-- Copyright (c) 2026 Pagos Cube LLC
-- SPDX-License-Identifier: GPL-3.0-or-later
-- Reversal for tests only (T-001-03): the signer's read of the networks' backend (0154).
REVOKE SELECT (backend) ON networks FROM bezent_signer;
