-- Copyright (c) 2026 Pagos Cube LLC
-- SPDX-License-Identifier: GPL-3.0-or-later
-- Reversal for tests only (T-001-03): the surplus alert strictly above the floor again (0030's).
ALTER TABLE assets
    DROP CONSTRAINT assets_surplus_alert_above_floor,
    ADD CONSTRAINT assets_surplus_alert_above_floor
        CHECK (surplus_alert IS NULL OR surplus_floor IS NULL OR surplus_alert > surplus_floor);
COMMENT ON COLUMN assets.surplus_alert IS
    'REQ-BK-10: the alert fires when surplus falls below this level, which is above the floor, so '
    'it fires before the floor is reached. NULL: the alert fires below the floor only.';
