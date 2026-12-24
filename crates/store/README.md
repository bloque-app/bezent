<!--
Copyright (c) 2026 Pagos Cube LLC
SPDX-License-Identifier: CC-BY-4.0
-->

# bezent-store: logins and grants

bezent's PostgreSQL schema lives in `migrations/` (applied by the migration owner, who owns every table,
trigger and function). This page is about who else may do what in it: the roles, the logins that hold
them, and the grant matrix. Issues #35, #33, #46 and #27; migrations `0045_owner_grants` and `0046_writer_guards` (the review of
PR #56).

## One login per service, one role per login

Every service logs in to the store as a login of its own. That login is a member of exactly one role,
its service's, and of nothing else, held `WITH INHERIT TRUE, SET FALSE` and without `ADMIN OPTION`. It
acts as itself for its whole life, through the privileges it inherits from the role; it cannot run
`SET ROLE` (#27), and it cannot grant its role to anyone. No role owns anything, so none can alter, drop
or disable a trigger, and none may create in the schema or the database.

| Service | Its login is a member of | Checked at start-up by |
|---|---|---|
| core | `bezent_core` | `bezent-core` |
| ingress API | `bezent_ingress` | `bezent-ingress` (`bezent_ingress::connect`) |
| webhook dispatcher | `bezent_webhooks` | `bezent-ingress`, for `[webhooks] database_url` |
| public status route (F-018, `REQ-ST-8`) | `bezent_public` | `bezent-ingress`, for `[public] database_url` |
| Kreivo endpoint | `bezent_kreivo_endpoint` | `bezent-kreivo-endpoint` |
| EVM endpoint | `bezent_evm_endpoint` | `bezent-evm-endpoint` |
| signer | `bezent_signer` | `bezent-signer` |
| each operator | `bezent_operator` | (the operator surface, F-014) |

At start-up, before it serves, each service runs the same check (`bezent_store::login::check_login`)
and refuses to start, saying why, unless:

- the server is PostgreSQL 16 or later (before 16 every member of a role may `SET ROLE` into it);
- the connection acts as its login (`current_user = session_user`);
- the login is not a role of the store's own, is no superuser, and cannot create roles or databases,
  replicate or bypass row security; nor can any role it reaches;
- the login holds no role `WITH ADMIN OPTION`, directly or through a role it reaches (with it, the
  login could grant its role to any other, the ingress's included, and every running service would
  gain the role's privileges at once);
- the login is a member of its service's role and of no other role, without SET: it can `SET ROLE`
  into no role at all;
- neither the login nor anything it reaches owns an object of the store;
- the store's migrations are exactly the ones the binary was built with, versions and checksums
  (`bezent_applied_migrations()`): a store behind, ahead, or migrated from other files is refused;
- the login's privileges, inherited ones included, are exactly its role's rows of the matrix below. A
  grant widened by hand (to the login or to the role) is refused.

Two older roles stay, holding nothing:

- `bezent_service`, which every service but the signer used to log in as a member of, is **retired**:
  it holds no privilege in a migrated store, and no login should be a member of it (the check refuses
  one that is). `bezent_ingress` keeps a membership of it, without SET (roles are shared by every
  database on a server, and an earlier migration of another database would grant it again).
- `bezent_endpoint` is the endpoints' **mark**: `bezent_kreivo_endpoint` and `bezent_evm_endpoint`
  hold it without SET, and the store's guards look for it ("an endpoint wrote this"). It holds no
  privilege; each endpoint's role holds its own.

## Every pool is one login's

A service makes its pool with `bezent_store::login::pool_options()` (the signer with its own
`pool_options`, which wraps it). A connection that comes back to the pool acting as another role than
its login is closed, never handed out again, and counted (`role_leaks`). That is the cause of the
flaky test of #27: a test ran `SET ROLE bezent_signer` on a connection of its owner pool and gave it
back still acting as the signer, and a later query of the same test drew it. Tests switch roles only
with `SET LOCAL ROLE` inside a transaction, and the test `pool_roles` fails on any session-level role
switch in the sources.

## The grant matrix

`src/grants.rs` (`MATRIX`) is the one statement of it; the store test `grant_matrix` asserts that a
migrated store grants exactly this, so a migration that widens any grant fails CI. The test reads the
catalogue, not a list: every table, view, sequence, function and schema of every schema but the
server's own, and the database, so an object added later is covered without a change to the test. A
grant to any grantee the matrix does not name (a login, a `pg_*` role, a new role), any PUBLIC grant
beyond those below, and any default privilege (`ALTER DEFAULT PRIVILEGES`) fails it. Every role also has
`USAGE` on the schema; PUBLIC holds nothing on any table and may call only three helpers that run with
the caller's own privileges (`is_terminal_state`, `route_usage_locked`,
`transfer_edge_needs_coordinate`). A privilege on some columns only is written `table(columns)`.

Who **writes** each record (INSERT, unless said otherwise; nothing is granted UPDATE but where shown,
and no role may DELETE or TRUNCATE anything but the dispatcher's own condition holds):

| Record | Written by |
|---|---|
| `intake`, `intake_answers`, `relayed_instructions` | ingress |
| `transfers` | ingress (requests: a bound deposit's destination on the issuing network and its refund destination on its arrival's, an unassociated arrival's refund on the arrival's network, 0049), core (withdrawals and refunds of them) |
| `transfers` columns, UPDATE | ingress: `expires_at`; core: `on_chain_reference` |
| `transitions` | ingress: only a request's decision, `Received` to `Accepted` or `Refused`, of a deposit or of the refund of an unassociated arrival, with no coordinate; core: every other edge, the ones that rest on chain data (the store refuses any other writer, 0046); each under the id the store's sequence drew for the session, never one a login chooses (0049) |
| `event_log` | each kind by the role whose events it records (0046): `transfer`, `transition` by the store's own triggers; `refusal` by the ingress; `key-compromise` by the role that detects it (the core, an endpoint on a network it covers, the signer), stamped by the store with its detector and detection key, one per pair (0049); `pause-requested` by the endpoints, the core or the signer; `delivery-anomaly` by the endpoints or the core; every other kind (conditions, reviews, the reserve check's pages) by the core |
| `intents` | core: a delivery order only on a final, executed observation of its transfer's source, for exactly the amount it carries (0049), to the deposit's destination and in the transfer's own asset and token (0050) |
| `unsigned_attempt_cancellations` | core: an attempt ordered and never signed, cancelled under an approved review resolution into `Refunding` (0051) |
| `book_entries`, `book_postings`, `book_quarantine` | core |
| `reserve_evaluations`, `reserve_statements`, `reserve_statement_abandoned`, `reserve_statement_objects` (0053: where the statement sink wrote each object, with its ETag and version id) | core |
| `pauses(asset, cause, evaluation_id, quarantine_id, reading_id, held_heads)` | core; no role holds `alert_seq`: a compromise pause is the store's own, on an alert's insert (0095). `DELETE` on `pauses`: core, its own blind hold only (0142, amendment 0028) |
| `observations`, `observation_outcomes`, `observation_ranges`, `final_heads` | Kreivo endpoint, EVM endpoint: each its own networks only, the Kreivo endpoint the issuing network, the EVM endpoint the EVM origin networks (the guard of 0049 on every chain table, by the session's login and the role it acts as; 0034 and 0035 before it) |
| `prepared_transactions`, `signed_transactions`, `non_execution_proofs` | Kreivo endpoint, EVM endpoint: each its own networks only, a preparation counting as its order's network and a signed transaction as its intent's (0049) |
| `reserve_readings` | Kreivo endpoint, EVM endpoint: each its own networks only (0049) |
| `other_token_ranges`, `evm_read_anomalies` | EVM endpoint: its own networks only (0152: how far it read the `Transfer`s into the vault of tokens it does not admit, apart from the watermark, one row per try at a gap, a `split` row when a gap of more than one block is split in halves, and an `abandoned` row when its tries are spent; a gap there never holds the watermark. The view `other_token_gaps` shows each gap with its tries. `evm_read_anomalies`: priority fees its providers disagreed on beyond tolerance, gaps given up; counted by `ops_observables()`) |
| `admitted_token_history` | nobody: the store's own trigger on `admitted_tokens` (0152: every token ever admitted on a network, so the EVM endpoint reads the vault's outflows of a token no longer admitted) |
| `fee_position_readings` | each endpoint: its own network only, at a final head it recorded (0110; the Kreivo endpoint since 0130: free less frozen). The core and the operators read it through `ops_observables()` only |
| `signatures` | signer (with the nonce and the asset it decoded from the bytes it signed, 0049) |
| `webhook_secrets`, `webhook_transfer_urls`, `webhook_condition_urls` | ingress |
| `webhook_deliveries`, `webhook_condition_holds` (and DELETE), `webhook_cursor(after)` UPDATE, `webhook_deliveries(state, attempts, next_attempt_at, leased_until, last_status, last_error, finished_at)` UPDATE | webhook dispatcher |
| `manual_actions(kind, transfer_id, to_state, network, block_number, block_hash, block_time, justification)`, `manual_approvals(action_id, justification, approved_output_network, approved_output_block_number, approved_output_block_hash, approved_output_position_kind, approved_output_position_index, approved_output_amount)` (0141: all six `approved_output_*` or none), `ledger_accounts(network, address, kind, reason)`; EXECUTE `operator_pause`, `operator_request_unpause`, `operator_approve_unpause`, `operator_record` (0091: the only way an operator pauses, lifts a pause or records an administrative act), `operator_release_directed_arrival` (0149: the return of a directed arrival of undeclared directing code, in `Received`, with its release; a second login approves it) | operators |
| `networks`, `assets`, `admitted_tokens`, `reserves`, `routes`, `requesters`, `requester_grants`, `requester_credentials`, `surplus_funding_addresses`, `endpoint_scopes`, `evm_endpoint_networks`, `directing_code` (0147: the directing code declared for a reserve, `REQ-AS-11`; append-only, its token admitted for the asset, its address in lower case on an `evm` network and never a reserve address or an admitted token there; 0148: only a declared one's arrival is minted or returned by the core; 0149: an undeclared one's leaves only by an operator's release, approved by a second login) | nobody: the migration owner's declarations |

Who **reads** what (SELECT):

| Role | Reads |
|---|---|
| core | every record but `requester_credentials`, `requesters`, `requester_grants` and the webhooks' tables; `late_mint_checks` (0075, 0076) it reads and settles (`checked_at`, `failures`, `held_cycles`, `settled_at`, `verdict` only: the store queues, nothing deletes) |
| ingress | the declarations (`networks`, `assets`, `admitted_tokens`, `reserves`, `routes`, `pauses`, `requesters`, `requester_grants`, `requester_credentials`, `surplus_funding_addresses`, `ledger_accounts_listed`), the requests (`intake`, `intake_answers`, `relayed_instructions`), `transfers`, `transitions`, `attempt_milestones`, `observations`, `observation_outcomes`, `event_log`, `event_log_head`, and the views `transfer_status`, `event_log_position`, `book_balances`; of the webhooks' tables, `webhook_deliveries` and the unsealed columns of the secrets and URLs. **No** intent, signature, signed bytes, proof, reading, book entry or posting, or reserve record (the `book_balances` view gives it the balances only) |
| Kreivo endpoint, EVM endpoint | (the EVM endpoint also `evm_endpoint_networks`, which logins record which EVM network, migration 0056) `networks`, `assets`, `admitted_tokens`, `reserves`, `endpoint_scopes`, `intents`, `signatures`, their own records (`observations`, `observation_outcomes`, `observation_ranges`, `observation_gaps`, `observation_watermarks`, `final_heads`, `prepared_transactions`, `signed_transactions`, `non_execution_proofs`, `reserve_readings`; the EVM endpoint also `fee_position_readings`, `other_token_ranges`, `other_token_gaps`, `admitted_token_history` and `evm_read_anomalies`, 0152) and `event_log`; the Kreivo endpoint also `observation_walk_anchors` (0052: blocks of a long history walk, so it resumes). **No** transfer, request or book |
| webhook dispatcher | `event_log`, `event_log_head`, `transfers`, `intake`, `intake_answers`, `requester_grants`, and the webhooks' tables, sealed columns included |
| public status route | the view `public_status` alone (0146, `REQ-ST-8`): a directed deposit's, its return's or refund's, and a withdrawal's or its refund mint's state, condition and coordinates, by bridge reference, with no column a requester supplied; the view reads the tables as its owner, so the role reads **no** table |
| signer | `intents` (the signing intent and the core's order), `prepared_transactions`, `signatures`, and since 0049 `admitted_tokens` and `signed_transactions(id, intent_id)` (to compare the bytes it decodes with the core's order: the token an asset is paid in, a cancel's target) and `event_log(seq)` (the position of an alert it appends); nothing else |
| operators | `admin_actions`, `event_log`, `pauses`, `transfer_status`, `manual_actions`, `manual_approvals`, `reviews`, `unassociated_arrivals`, `ledger_accounts`, `ledger_accounts_listed`, `book_quarantine`, `surplus_funding_addresses`, `reserve_evaluations`, `reserve_statements`, `reserve_statement_abandoned`, `reserve_statement_objects`, `reserve_readings`, and the view `refused_deposits` (0157): of each refused deposit request, the coordinate it claimed (empty unless whole, on a declared network, with a block hash of exactly 32 bytes), the amount, the named error and the time, and nothing else (no `intake`, no `intake_answers`). A row says that a request naming the arrival was refused, not that the arrival itself was refused. `block_hash` is text the requester gave, and a 32-byte account written as hexadecimal looks the same, so the column is not free of accounts |
| `bezent_service`, `bezent_endpoint` | nothing |

Who may **call** what (EXECUTE; the functions that run as the owner are marked *definer*):

| Role | Calls |
|---|---|
| core | `ops_observables` *definer* (0090), `attempt_proof` *definer*, `attempts_unproven` *definer*, `pause_reading_is_supply_mismatch` *definer*, `directed_deposit` *definer* (0144: the deposit of a final directed arrival), `directed_window_fits` and `directed_review_refund_open` (0145: whether a directed deposit fits in its route's window, and whether it may leave its review into `Refunding`), `directing_declared` (0148), `directed_capacity_fits`, `directed_token_held` *definer* and `directed_arrival_token_held` *definer* (0150: whether a directed deposit fits in its route's capacity, and whether an upgrade of its token holds it), `directing_code_hold` *definer* (0149: the statement holds the declarations while it reads them), `source_bindable`, `funding_arrival`, `one_business_day_after`, `bezent_writer_holds` |
| ingress | `source_bindable`, `funding_arrival`, `bezent_writer_holds` |
| Kreivo endpoint, EVM endpoint | `bezent_writer_holds`, `bezent_endpoint_writer`, `bezent_evm_endpoint_writer`, `bezent_row_network`, `observation_kind_on_network`, `observation_kind_for_event`, `observation_writer_covers` (the guards' helpers, which run as the inserting login) |
| signer | `attempt_gate_open` *definer*, `pause_holds_intent` *definer* (0125: whether a pause holds a signing intent whose attempt has no signature, amendment 0022 A1b), `statement_place_refusal` *definer* |
| operators | `ops_observables` *definer* (0090), `source_bindable`, `funding_arrival`, `one_business_day_after`, `operator_pause` *definer*, `operator_request_unpause` *definer*, `operator_approve_unpause` *definer*, `operator_record` *definer*, `operator_release_directed_arrival` *definer* (0149: the release of a directed arrival whose directing contract is not declared), `operator_request_token_hold_lift` *definer* and `operator_approve_token_hold_lift` *definer* (0150: the two-person lift of the hold an upgrade of an origin token puts on directed intake) |

Every service and the operators also call `bezent_applied_migrations()` *definer*, which lists the
migrations applied to the store, for the start-up check. The trigger functions that run as the owner
(`event_log_assign_seq`, `transfers_log_created`, `transitions_apply`, `transfers_source_verified_final`)
fire without an EXECUTE grant and are nobody's to call.

## What the store refuses whoever writes it

Grants say who may write a table; the guards say what. Two of them hold guardrails 2 and 3 (`INV-6`,
`REQ-RQ-7`) whatever login writes (0046):

- A transfer reaches `Source-Final` (by a transition, a review's exit, or an insert at Source-Final for
  a bound deposit) only when the observation at its source coordinate is final: its outcome is `final`
  (so not `withdrawn`), decided at a recorded final head at or above the observed block with the same
  hash, and no recorded final head at the observed height has another hash than the one observed.
- Only the core records a transition that rests on chain data. The ingress records a request's decision
  out of `Received`, and nothing else.

The audit of PR #56 added these (0049), for every login but the owner:

- Each endpoint's login writes only its own networks' chain records (observations, outcomes, ranges,
  final heads, readings, prepared and signed transactions, proofs), checked by the session's login.
- A delivery order rests on a final, executed observation of its transfer's source and orders exactly
  what it carries: a mint, the arrival's amount scaled to the asset (rounded down), of the asset's
  issuing asset, on the issuing network; a payout of a withdrawal, the redemption's amount scaled to the
  destination's token, to its destination; a refund mint, the redemption's amount to its redeemer; a
  payout of an unassociated arrival's refund, the arrival's amount on its network.
  Since 0050 (issue #36) the order's other fields are tied too: a mint's `to` is the 32-byte account the
  deposit's destination decodes to (`0x` and 64 hex digits, or SS58); a payout's `asset` is its transfer's
  and its `token`, when it names one, the token admitted for that asset on the destination network (an
  unassociated arrival's refund: the arrival's own token, or, its token not being admitted, that token and
  no asset).
  Since 0050 too, a network admits one token per asset (a unique index on `admitted_tokens (network,
  asset)`): the payout's scaling and its token check read the same row.
- A transition's id, like a transfer's, is the one the store's sequence drew for the session.
- A `key-compromise` alert carries the detector and detection key the store stamps on it; a detector
  looks only for its own, so a row another role wrote never suppresses it.
- A `key-compromise` alert pauses the bridge in the transaction that records it (0095, a definer trigger
  no role may call): one pause per alert, naming it, global but for the core's `scope` `asset` (`INV-4`,
  0040). No service inserts, edits or deletes such a pause, and a repeated detection makes none.
- Since 0142 (amendment 0028), a row of `pauses` of cause `blind` is a **hold** (`kind` `hold`, generated; every other
  row is `kind` `pause`): the reserve check cannot see the asset. It refuses new work exactly as a pause does, since
  every reader reads `pauses`. The core inserts one per asset at most, only naming an evaluation of that asset that did
  not hold, and deletes it only once the asset's latest evaluation (by id) holds and is later than the one it names;
  the store refuses the core every other `DELETE` (`pauses_guard_delete`). The core no longer inserts a `REQ-IC-2` pause
  naming an evaluation (rows from before 0142 stay pauses). `operator_request_unpause` refuses a hold: it lifts itself.
  `networks.reserve_blind_page_seconds` (default 600, at most 3600) is how long an asset may be held before the core
  pages `reserve-blind`; the operator sets it per network beside `reserve_point_lag_seconds`.
  A hold carries `held_heads` (each of its asset's networks' latest final head and watermark when it was placed), and
  the core may delete a hold only while the asset's latest evaluation holds and names a book cut. `reserve_check_holds
  (asset)` (definer; the core may call it, and `pause_holds_intent` does) is whether that is so: the core's gate and the
  signer hold an asset for which it is false, whatever `pauses` says. The latest evaluation is the latest by id
  (`reserve_evaluations_latest_by_id`). `ops_observables()`'s `pauses_in_force` counts pauses only;
  `holds_in_force` and `hold_age_seconds` count holds.
- A bound deposit's destination is on the issuing network and its refund destination on its arrival's
  network; an unassociated arrival's refund pays out on the arrival's network; neither is accepted
  otherwise.

Since 0144 (F-018 T-018-06, amendment 0029), whoever writes it, the owner included: a directed arrival (`directed_arrival`, 0143)
is bound by no request. `source_bindable()` keeps `deposit` and `refund` false for it, so the ingress's lookup never offers it
(`ERR-SourceNotFound`), and has two further purposes, `directed_deposit` and `directed_return`, each true for a directed arrival and
for nothing else. A transfer bound to one is the core's deposit or the core's return, written by the core's login (or the owner's):
the deposit by `directed_deposit()`, at `Source-Final`, with a bridge reference derived from the coordinate, the observation's
`detail.recipient` as destination on the issuing network, its `detail.refund` as refund destination on the arrival's network, and no
intake row; the return (the refund of an unassociated arrival) to the observed `detail.refund`, with no refund destination of its
own. Any other destination, refund destination or writer is refused, as is a refund that is empty, the zero address, a reserve
address or the directing contract (compared without case on an `evm` network), and no request's answer names such a transfer. An
`unpaired_direction` is bound by nothing. A deposit made this way carries a `request_reference` that is a label of its coordinate
(`directed:<network>:<block>:<hash>:<kind>:<index>`), since the column is not null; the requests' readers reach a transfer through
`intake_answers`, so none of them reads it. `transfers_source_bindable()` became `SECURITY DEFINER` (it only reads) so the core, which
may not call the coordinate lock, binds without a wider grant.

Since 0145 (F-018 T-018-07 to T-018-09, amendment 0029 A5, Open 1 to 3) a directed arrival's deposit and return can move. A
deposit may hold `CND-DepositWindow` (Open 1: a directed deposit over what its route's window has left waits): a route's window
(`route_usage_locked()`) counts a deposit from when it was made, or, if it waited, from when it left the condition, and every
deposit still waiting as a claim on it, so first come first served by coordinate holds against requesters' deposits too (Open 5: no
separate share); `directed_window_fits()` is the core's question for one deposit, under the route's lock. The core's return of a
directed arrival is accepted `Received -> Accepted` by the core with no recorded release (Open 3: no second approver); any other
refund of an unassociated arrival still needs one. And a directed deposit in review, entered from `Source-Final` holding
`CND-DestinationRefused` with no signature or signed bytes on any of its intents (`directed_review_refund_open()`), may be resolved
into `Refunding` by an approved resolution (Open 2): its first attempt, ordered and never signed, is cancelled under it (the 0051
table now takes a first attempt of such a deposit), and its refund is a transfer with `refund_of` the deposit, its asset and
amount, to its refund destination, with the return's `bz-u-` bridge reference and payout reference, so the arrival is returned
once whichever way. No other transfer gains that edge.

Since 0150 (F-018 T-018-22 to T-018-25, amendment 0031) a directed deposit over its route's capacity holds
`CND-DepositCapacity` and leaves it in coordinate order (`directed_capacity_fits()`, under the route's lock; while it waits it is
in flight for `route_usage_locked()`, but a deposit waiting at `Source-Final` in `CND-DepositWindow` or held there in
`CND-TokenUpgraded` is in flight for neither count; one held in `CND-TokenUpgraded` later, in `Delivering` or `Needs-Review`, stays in flight); what a request sees of the window is `route_window_used()`, which counts a waiting directed deposit only for one
window from when it began to wait, and the waiting ones together for at most the window's limit (`directed_window_fits()` still
counts every one waiting ahead, so the queue drains in order; `routes.request_reserve`, which would bound a deposit that is, or waits
behind, one that began to wait more than a window ago to (1 - `request_reserve`) of the limit, is 0, not in force, until the owner
rules on `d-f018-window-reserve`); an upgrade of an admitted origin
token (`token_upgrade`, 0147), not withdrawn, holds every directed deposit of it at or after its block in `CND-TokenUpgraded`
(`directed_token_held()`; `intents_guard_token_hold()` refuses a mint order for one) until one operator requests the lift and
another approves it (`admin_actions` kinds `token-hold-lift-request` and `token-hold-lift`); and `directed_review_refund_open()` is
judged on the evidence at resolution: the newest attempt-1 dry run must be the destination's refusal with the asset Live, either
the one whose deadline began the review or one ordered after it began, never a refusal older than an unknown.

An attempt that was ordered and never signed (issue #25, 0051) stood in the way of a withdrawal's refund for
good: it has an intent and, there being no signed transaction, no proof of non-execution to record. The core
cancels it, once, under an approved review resolution into `Refunding` of that transfer; the store accepts
the cancellation only when the attempt is the transfer's next one, ordered, its predecessor proven not
executed at finality, and nothing was signed for it (no signature, no signed bytes). From then on it records
no intent, signature or signed bytes for that attempt, and `attempts_unproven()` does not list it.

## Operators: one login each (REQ-GV-5)

Every operator logs in as a login of their own, a member of `bezent_operator`; **a login is never
shared**. The store stamps the session's login as a manual action's actor and as an approval's approver
(`manual_actions.actor`, `manual_approvals.approver`, migration 0015), and refuses an approval by the
action's own login. A login two people share could therefore act and approve as one person, or approve
nobody's action at all: value that needs a second approver (REQ-GV-5) would never move. An operator who
leaves has their login dropped (`DROP ROLE`); their recorded actions keep their name.

## Connecting over TLS

Every service connects through `bezent_store::tls::connect`, which builds the pool with rustls (no OpenSSL) and
reads the policy from the database URL it is given (the URL in the service's configuration or secret file):

```
postgres://<login>@<host>:5432/<database>?sslmode=verify-full&sslrootcert=/etc/bezent/rds-ca.pem
```

- `sslmode=disable | require | verify-ca | verify-full`, as in libpq. `require` fails unless the server offers TLS,
  and encrypts, but does not verify the certificate (unlike libpq, even with `sslrootcert`); only `verify-ca` and
  `verify-full` do. `verify-full` checks the certificate chain against `sslrootcert` (a PEM bundle, added to the bundled web roots;
  mount it, it is not in any image) and the host name. Production uses `verify-full`.
- **No image embeds a CA bundle.** The CA bundle is a deployment specific: the deployment mounts it at a path and sets
  `sslrootcert` in the database URL to that path (for AWS RDS, e.g. the global bundle from
  https://truststore.pki.rds.amazonaws.com/ verified against its published checksum). With `verify-ca` or `verify-full`
  and no `sslrootcert`, only the bundled web roots are trusted, which do not include RDS's CA, so such a database
  needs the file. `require` needs no bundle (it encrypts without verifying).
- **No silent downgrade.** `allow` and `prefer` fall back to a plain connection, so they are refused, and so is a URL
  with no `sslmode`, for any server that is not on this machine (a loopback address or a Unix socket). A server
  that does not offer TLS, or whose certificate does not verify, stops the service from starting.
- The error never repeats the URL, which holds the password.

`crates/store/tests/tls.rs` checks this against a server that forces TLS with a throwaway CA and one that offers none
(the `database TLS` job of `ci.yml`; locally, `tools/ci/tls-postgres.sh <dir>` starts the first and prints the
variables the test reads).

## Deploying

The order matters: running `0045` empties `bezent_service` at once, so services of the previous release
stop working as soon as it runs. As the migration owner, on the release's store:

1. **Stop** every service (core, ingress and its webhook dispatcher, both endpoints, signer).
2. **Migrate** the store to the release (`0045`, `0046`, …) with `bezent-migrate` (the image
   `ghcr.io/bloque-app/bezent-migrate`; `services/migrate`). The services check the store's whole
   migration set at start-up and refuse a store that is behind.

   ```
   bezent-migrate --url-file /run/secrets/owner-db-url --check   # changes nothing; exit 3 pending, 4 diverged
   bezent-migrate --url-file /run/secrets/owner-db-url --login <each service and operator login>...
   ```

   A deployment may declare one external login that only reads, as `[reader]` in the `--config` file
   (`services/migrate/src/owner.rs`). The grants check then accepts `CONNECT` on the database, `USAGE` on one
   schema, `SELECT` on the named views of it and `EXECUTE` on one function of it, by exact name and none with grant
   option, and nothing else. It also reports that login if it is a superuser, can create roles or databases, can
   replicate, bypasses row security, has no expiry date, owns anything, holds a grant elsewhere, or has any
   membership but the owner's `ADMIN OPTION` on it. It does not judge what the views and the function give out. A
   declared login that does not exist is reported in one line and is not a finding.

   The owner may be a superuser or, on a managed server that has none, a login with `CREATEROLE` and `CREATEDB`
   that owns the database (on AWS RDS, the master user: `rds_superuser` is not a superuser). From PostgreSQL 16 a
   role that creates a role is recorded as a member of it with `ADMIN OPTION`; the migrations keep that and drop
   any `SET` or `INHERIT` the server's `createrole_self_grant` adds, so that, as recorded, the owner does not act as a
   service role nor inherit its privileges, and it keeps the `ADMIN OPTION` it needs to grant each role to a login.
   The owner is refused only if it can act as a service role or inherit it (a membership with `SET` or `INHERIT`).

   **That separation is a tripwire, not an enforced property.** `ADMIN OPTION` lets the owner grant itself a service
   role `WITH SET`, `ALTER ROLE <service role> LOGIN PASSWORD '…'` and log in as it, and (as owner of the tables) disable
   the append-only triggers, as a superuser owner could. Nothing in the server stops it. What the store does is make
   it visible: the runner refuses an owner that holds `SET` or `INHERIT`, and its grants check (also under `--check`,
   on a store that is current) reports a store role that can log in, and a login other than the owner holding `ADMIN
   OPTION` on a store role or reaching several. The guarantee is operational: **the owner is a cold credential**, used
   only by the migration runner (its URL file mounted only into the migration job), never on a service host and never
   in a service's configuration. Services and operators use their own logins, which are checked at start-up.

   For a hard guarantee, create the store's roles with a separate, even colder provisioner (a `CREATEROLE` login
   that holds the `ADMIN OPTION` and runs the statements that grant a role to a role or a login) and migrate as an
   owner that has neither `CREATEROLE` nor `ADMIN OPTION`. The owner cannot give itself what it was never given. This
   needs the migrations' role-edge statements (such as `0034`'s `GRANT bezent_endpoint TO bezent_kreivo_endpoint`) moved
   to the provisioner's step; the migrations do not support that split yet. The owner cannot drop its own `ADMIN
   OPTION` afterwards (only its grantor can, and on RDS that is `rdsadmin`), nor does dropping its `CREATEROLE`
   help, since the chain itself needs the `ADMIN OPTION`.

   Create the store's roles with the owner, not with another login: a role made by a superuser leaves a
   `CREATEROLE` owner without `ADMIN OPTION` on it (`GRANT <role> TO <owner> WITH ADMIN TRUE, INHERIT FALSE, SET
   FALSE`, as a superuser, repairs that). `services/migrate/tests/migrate.rs` runs the
   whole chain as such an owner and compares the result with a superuser's run (the `migrate-createrole-owner` job of
   `ci.yml` does it on a server of its own).

   The owner's URL (`sslmode=verify-full` and `sslrootcert`, as above) is read from the file, and is never
   printed. Mount it as a secret and pass `--url-file`: that is the way to run it in production.
   `--url-env <NAME>` reads it from an environment variable instead; it is **discouraged**, because the
   credential then stays in the process environment (visible to `docker inspect` and `/proc/<pid>/environ`). The run prints `applied <version>` for each
   migration it applies, and nothing else of the store. It refuses, changing nothing (exit 4), a store whose
   history differs from the release's: an applied version the release lacks, a different checksum, a migration
   that did not finish, a pending version below an applied one, or tables with no history. It refuses a login
   that is a member of a service role. Once the store is at the release it runs the catalogue-wide grants check of
   the store tests (every grant the matrix does not name, every role off its rows, every function PUBLIC may call
   beyond the listed ones, every role that reaches a store role and is not one of the `--login` names); it exits 5
   on a finding (`--grants report` prints and exits 0, `--grants skip` does not run it). It seeds nothing: test
   data is the sidecar's alone.

   **A partial migrate is possible, and the runner is re-runnable.** Each migration commits on its own, so a
   failure at version N leaves the versions before N applied; the run exits 1 and names N. The services refuse
   a store that is not exactly at their release, so they stay **down** until a later run applies N and what
   follows. Fix the cause (or the release) and run again: it resumes at N and does not repeat the versions
   already applied. It is never all-or-nothing, and `bezent-migrate --check` tells where the store stands.

   **Locks.** The runner waits at most `--lock-timeout` seconds (default 300; `0` waits for ever) for any lock,
   and fails with a lock-timeout error instead of queueing behind a session that holds one (a service you
   forgot to stop, or an idle transaction), which would also queue everything behind the migration. Two
   runners on one database serialise: the second waits, then finds nothing to do (or fails at the timeout).
   It sets no `statement_timeout`: a long migration is not an error.
3. **Bring every login to its role alone**: run the block below once per service login, with the
   login's name and its role. It is safe on a login made for an earlier release, and on a new one.
   **An EVM endpoint login also needs its network** (migration 0056, `DEC-8`). Each EVM endpoint instance
   records one network, and the store refuses every record of an EVM network its login is not mapped to
   (`BZ001`). As the migration owner, insert one row per login and network, **before starting that instance**:

   ```sql
   -- deploy: one row per EVM endpoint login and the one network it runs
   INSERT INTO evm_endpoint_networks (login, network) VALUES ('bezent_evm_base_prod', 'base');
   ```

   The EVM endpoint refuses to start if its login has no row for its own network, naming both. A login that
   already held `bezent_evm_endpoint` when 0056 ran was mapped to **every** EVM origin network declared at that
   moment; delete the surplus rows (`DELETE FROM evm_endpoint_networks WHERE login = '…' AND network <> '…'`) so
   each login keeps only its own. Other services read nothing of this table.
4. **Make each operator's login** (one per person, below) and bring it to `bezent_operator` the same way.
5. **Check** every login (the query at the end) and **start** the services. Each runs its own check
   before it serves and refuses to start, saying why, if anything is left.

Create a login that does not exist yet with its own password (kept in the service's secret file, never
in its config); the name is the deployment's choice:

```sql
CREATE ROLE bezent_core_prod LOGIN PASSWORD '…';
```

Then bring it to its role alone. The block revokes every membership the login holds **whoever granted
it** (a plain `REVOKE bezent_service FROM x` only removes the grants the current role made, leaves any
other with a WARNING, and the service then refuses to start), and `CASCADE` takes away whatever the
login granted on with an `ADMIN OPTION`. It makes the login `INHERIT` (a signer login made before
`0045` was `NOINHERIT`, because it ran `SET ROLE`; it would now hold no privilege and be refused),
revokes any privilege granted to the login itself, and grants the role `WITH INHERIT TRUE, SET FALSE`,
without `ADMIN OPTION`:

```sql
-- deploy: bring a login to its role alone (run as the migration owner; as a superuser where an
-- earlier membership was granted by one)
DO $$
DECLARE
    login TEXT := 'bezent_core_prod';   -- the service's login
    svc   TEXT := 'bezent_core';        -- its role: bezent_core, bezent_ingress, bezent_webhooks, bezent_public,
                                        -- bezent_kreivo_endpoint, bezent_evm_endpoint, bezent_signer
                                        -- or, for an operator, bezent_operator
    m RECORD;
BEGIN
    EXECUTE format('ALTER ROLE %I LOGIN INHERIT', login);
    FOR m IN SELECT g.rolname AS grp, gr.rolname AS grantor FROM pg_auth_members a
             JOIN pg_roles g ON g.oid = a.roleid
             JOIN pg_roles u ON u.oid = a.member
             JOIN pg_roles gr ON gr.oid = a.grantor
             WHERE u.rolname = login LOOP
        EXECUTE format('REVOKE %I FROM %I GRANTED BY %I CASCADE', m.grp, login, m.grantor);
    END LOOP;
    EXECUTE format('REVOKE ALL ON ALL TABLES IN SCHEMA public FROM %I', login);
    EXECUTE format('REVOKE ALL ON ALL SEQUENCES IN SCHEMA public FROM %I', login);
    EXECUTE format('REVOKE ALL ON ALL FUNCTIONS IN SCHEMA public FROM %I', login);
    EXECUTE format('REVOKE ALL ON SCHEMA public FROM %I', login);
    EXECUTE format('REVOKE ALL ON DATABASE %I FROM %I', current_database(), login);
    EXECUTE format('GRANT %I TO %I WITH INHERIT TRUE, SET FALSE', svc, login);
END
$$;
```

A login must not be a superuser, nor able to create roles or databases, replicate or bypass row
security (`ALTER ROLE … NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS`, as a superuser; a login the `CREATEROLE` owner creates has none of them already),
and must not own the database or any object in it (the check refuses a login that is the
database's `datdba`): if it does, `ALTER DATABASE … OWNER TO` the migration owner first, and
`REASSIGN OWNED BY` the login `TO` the migration owner.

The sidecar (`services/sidecar`) and the tests make their logins the same way
(`bezent_store::login::ensure_login`).

### Operators: one login each

Each operator gets a login of their own, never shared, made with the block above and `svc` set to
`bezent_operator`:

```sql
CREATE ROLE ops_alice LOGIN PASSWORD '…';
-- then the block above, with login := 'ops_alice' and svc := 'bezent_operator'
```

No service checks an operator's login at start-up (the operator surface, F-014, will). Until then,
check them with the query below.

### Check every login

Every login that is a member of a store role must hold exactly one membership, of one store role, with
INHERIT, without SET or ADMIN, have none of the dangerous attributes, and own nothing in the database.
This lists every login that breaks any of that, and why; it must return no rows:

```sql
-- deploy: check every login of a store role
WITH store_roles(name) AS (VALUES ('bezent_service'), ('bezent_core'), ('bezent_ingress'),
         ('bezent_endpoint'), ('bezent_kreivo_endpoint'), ('bezent_evm_endpoint'),
         ('bezent_webhooks'), ('bezent_public'), ('bezent_signer'), ('bezent_operator')),
logins AS (
    SELECT DISTINCT u.oid, u.rolname FROM pg_auth_members a
    JOIN pg_roles g ON g.oid = a.roleid JOIN pg_roles u ON u.oid = a.member
    WHERE g.rolname IN (SELECT name FROM store_roles) AND u.rolcanlogin
)
SELECT l.rolname, problem FROM logins l, LATERAL (
    SELECT 'is a member of ' || string_agg(g.rolname::text, ', ') AS problem
    FROM pg_auth_members a JOIN pg_roles g ON g.oid = a.roleid
    WHERE a.member = l.oid HAVING count(*) <> 1
    UNION ALL
    SELECT 'holds ' || g.rolname::text || ' with SET, with ADMIN or without INHERIT'
    FROM pg_auth_members a JOIN pg_roles g ON g.oid = a.roleid
    WHERE a.member = l.oid AND (a.set_option OR a.admin_option OR NOT a.inherit_option)
    UNION ALL
    SELECT 'is a superuser, or may create roles or databases, replicate or bypass row security'
    FROM pg_roles r WHERE r.oid = l.oid
      AND (r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls)
    UNION ALL
    SELECT 'owns objects of this database'
    WHERE EXISTS (SELECT 1 FROM pg_class WHERE relowner = l.oid)
       OR EXISTS (SELECT 1 FROM pg_proc WHERE proowner = l.oid)
       OR EXISTS (SELECT 1 FROM pg_namespace WHERE nspowner = l.oid)
       OR EXISTS (SELECT 1 FROM pg_database WHERE datname = current_database() AND datdba = l.oid)
) p
ORDER BY 1, 2;
```

The store test `s5_the_readme_brings_an_old_login_to_its_role_alone` runs both blocks of this section
as written, on a login made the way an earlier release made them.
