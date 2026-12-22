-- SPDX-License-Identifier: GPL-3.0-or-later
-- F-004, review S6 (REQ-BK-10), ruled by @pandres95 on the decision form (`d-busdc-surplus-levels-2`,
-- option (a)): an asset's `surplus_alert` may equal its `surplus_floor`. bUSDC declares a floor of 0
-- and an alert of 0, which 0030's strict `>` refused. Alert = floor means the alert fires only when
-- surplus falls below the floor; the core already reads the alert as `surplus < surplus_alert`, so
-- surplus equal to both fires nothing. NULL stays as 0030 had it: either level NULL passes the
-- check (and the core then reports `surplus-levels-undeclared`).

ALTER TABLE assets
    DROP CONSTRAINT assets_surplus_alert_above_floor,
    ADD CONSTRAINT assets_surplus_alert_above_floor
        CHECK (surplus_alert IS NULL OR surplus_floor IS NULL OR surplus_alert >= surplus_floor);

COMMENT ON COLUMN assets.surplus_alert IS
    'REQ-BK-10: the alert fires when surplus falls below this level, which is at or above the '
    'floor: above it, the alert fires before the floor is reached; equal to it, the alert fires '
    'below the floor only (0151). NULL: the alert fires below the floor only.';
