-- SPDX-License-Identifier: GPL-3.0-or-later
-- Issue #156: the reserve check looks for supply mismatch events on every evaluation, and read the
-- whole supply history to do it. Two partial indexes let it read the flagged readings and each
-- one's predecessor instead. Additive: indexes only, no change to any row, grant or result.

-- The flagged supply readings of a subject: what a mismatch event can start at.
CREATE INDEX reserve_readings_supply_flagged
    ON reserve_readings (subject, network, block_number, id)
    WHERE kind = 'supply' AND mismatch;

-- The supply readings that say something of a mismatch (flagged or known), in block order: each
-- flagged reading's predecessor is one probe here.
CREATE INDEX reserve_readings_supply_run
    ON reserve_readings (subject, network, block_number, id)
    WHERE kind = 'supply' AND (mismatch OR amount IS NOT NULL);
