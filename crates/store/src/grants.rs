// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! The grant matrix: what each role may do in the store, and all it may do (issues #35, #33;
//! `REQ-AR-3`, `REQ-OB-6`, `INV-8`, `INV-9`, `REQ-GV-5`).
//!
//! [`MATRIX`] is the one statement of it. The store test `grant_matrix` reads every role's
//! privileges from a migrated store and asserts they are exactly these, so a migration that widens
//! a grant fails CI; every service checks its own login against its role's rows at start-up
//! ([`crate::login::check_login`]), so a store whose grants were widened by hand is refused.
//! `crates/store/README.md` explains it in prose.
//!
//! A pause by compromise is deliberately absent: no role holds `pauses(alert_seq)`, nor anything on
//! `pauses` beyond the core's asset pauses and holds, and the signer and the endpoints hold nothing
//! on it. The store makes it on the alert's insert (migration 0095), so issue #77 widened nothing
//! here. The core's `DELETE` on `pauses` (amendment 0028, migration 0142) lifts only its own blind
//! hold: the store's trigger refuses it any other row.
//!
//! A privilege is one of:
//! - `SELECT`, `INSERT`, `UPDATE`, `DELETE`, `TRUNCATE`, `REFERENCES`, `TRIGGER` on a table or
//!   view of the schema, named alone when held on the whole relation, and as `table(col,…)` when
//!   held on some columns only;
//! - `USAGE`, `SELECT`, `UPDATE` on a sequence;
//! - `EXECUTE` on a function, named with its argument types: every function of the schema the role
//!   may call, but a [`PUBLIC_FUNCTIONS`] one (those run with the caller's own privileges, and
//!   every role may call them).

use sqlx::PgConnection;

/// The roles the matrix covers: every role the migrations create.
pub const ROLES: &[&str] = &[
    crate::SERVICE_ROLE,
    crate::CORE_ROLE,
    crate::INGRESS_ROLE,
    crate::ENDPOINT_ROLE,
    crate::KREIVO_ENDPOINT_ROLE,
    crate::EVM_ENDPOINT_ROLE,
    crate::WEBHOOKS_ROLE,
    crate::PUBLIC_ROLE,
    crate::SIGNER_ROLE,
    crate::OPERATOR_ROLE,
];

/// The functions any role may call: helpers that run with the caller's privileges (`SECURITY
/// INVOKER`) and that check constraints, indexes and the services use. No other function of the
/// schema is PUBLIC's (F1 of migration 0017).
pub const PUBLIC_FUNCTIONS: &[&str] = &[
    "is_terminal_state(transfer_state)",
    "route_usage_locked(text,text,text,bigint)",
    // F-018 (migration 0150, amendment 0031): what a route's window has used as a request sees it.
    "route_window_used(text,text,text,bigint)",
    "transfer_edge_needs_coordinate(transfer_state,transfer_state)",
];

/// (role, privilege, objects): every privilege each role holds. A role or privilege not listed
/// holds nothing. [`crate::SERVICE_ROLE`] and [`crate::ENDPOINT_ROLE`] hold nothing (migration
/// 0045): the first is retired, the second is only the mark the store's guards look for.
pub const MATRIX: &[(&str, &str, &[&str])] = &[
    // The core: it records intents, transitions, the book and the reserve check, and reads every
    // record but the requesters' credentials and the webhooks'.
    (
        crate::CORE_ROLE,
        "SELECT",
        &[
            "admitted_tokens",
            "assets",
            "attempt_milestones",
            "book_balances",
            "book_entries",
            "book_postings",
            "book_quarantine",
            "deposit_conversions",
            // F-018 (migration 0147): the directing code declared for a reserve, for the statement.
            "directing_code",
            "endpoint_scopes",
            "event_log",
            "event_log_head",
            "event_log_position",
            "final_heads",
            "intake",
            "intake_answers",
            "intents",
            "late_mint_checks",
            "ledger_accounts",
            "ledger_accounts_listed",
            "manual_actions",
            "manual_approvals",
            "networks",
            "non_execution_proofs",
            "observation_gaps",
            "observation_outcomes",
            "observation_ranges",
            "observation_watermarks",
            "observations",
            "pauses",
            "prepared_transactions",
            "relayed_instructions",
            "reserve_evaluations",
            "reserve_readings",
            "reserve_statement_abandoned",
            "reserve_statement_objects",
            "reserve_statements",
            "reserves",
            "reviews",
            "routes",
            "signatures",
            "signed_transactions",
            "surplus_funding_addresses",
            "transfer_status",
            "transfers",
            "transitions",
            "unassociated_arrivals",
            "unsigned_attempt_cancellations",
        ],
    ),
    (
        crate::CORE_ROLE,
        "INSERT",
        &[
            "book_entries",
            "book_postings",
            "book_quarantine",
            "event_log",
            "intents",
            "pauses(asset,cause,evaluation_id,quarantine_id,reading_id,held_heads)",
            "reserve_evaluations",
            "reserve_statement_abandoned",
            "reserve_statement_objects",
            "reserve_statements",
            "transfers",
            "transitions",
            "unsigned_attempt_cancellations",
        ],
    ),
    (
        crate::CORE_ROLE,
        "UPDATE",
        &[
            "late_mint_checks(checked_at,failures,settled_at,verdict,held_cycles)",
            "transfers(on_chain_reference)",
        ],
    ),
    // Amendment 0028 (0142): the core lifts its own blind hold, and nothing else; the store's
    // trigger refuses any other row, and a hold while the asset's latest evaluation does not hold.
    (crate::CORE_ROLE, "DELETE", &["pauses"]),
    (
        crate::CORE_ROLE,
        "EXECUTE",
        &[
            "attempt_proof(bigint,integer)",
            "attempts_unproven(bigint)",
            "bezent_applied_migrations()",
            "bezent_writer_holds(text,oid)",
            // F-018 (migration 0150, amendment 0031): whether an upgrade of a directed arrival's
            // token holds it, and whether a directed deposit fits in its route's capacity.
            "directed_arrival_token_held(text,text,bigint)",
            "directed_capacity_fits(bigint)",
            // F-018 (migration 0144): the core's deposit for a final directed arrival.
            "directed_deposit(text,bigint,bytea,position_kind,bigint)",
            // F-018 (migration 0145): whether the issuing network's refusal of a directed
            // deposit's destination is recorded (the evidence of its review exit), whether the
            // deposit may leave its review into Refunding, and whether it fits in what its route's
            // window has left.
            "directed_refusal_recorded(bigint,text,bigint,bytea,timestamp with time zone)",
            "directed_review_refund_open(bigint)",
            "directed_token_held(bigint)",
            "directed_window_fits(bigint)",
            // F-018 (migration 0148, review M3 of PR #139): whether a directed arrival's directing
            // contract is declared, asked before the core decides it (REQ-AS-11).
            "directing_declared(text,text,text,bigint)",
            // F-018 (migration 0149, review L4 of PR #139): the statement holds the declarations
            // in SHARE mode while it reads them.
            "directing_code_hold()",
            "funding_arrival(text,text,text,bigint)",
            "one_business_day_after(timestamp with time zone)",
            "ops_observables()",
            "pause_reading_is_supply_mismatch(text,bigint)",
            "reserve_check_holds(text)",
            "review_entered_from(bigint)",
            "source_bindable(text,text,bigint,bytea,position_kind,bigint)",
        ],
    ),
    // The ingress API: requests, their answers and first transitions, the log's refusals, webhook
    // registration. It reads no intent, signature, signed bytes, proof, reading, book or reserve
    // record, and no sealed webhook column.
    (
        crate::INGRESS_ROLE,
        "SELECT",
        &[
            "admitted_tokens",
            "assets",
            "attempt_milestones",
            "book_balances",
            "deposit_conversions",
            "event_log",
            "event_log_head",
            "event_log_position",
            "intake",
            "intake_answers",
            "ledger_accounts_listed",
            "networks",
            "observation_outcomes",
            "observations",
            "pauses",
            "relayed_instructions",
            "requester_credentials",
            "requester_grants",
            "requesters",
            "reserves",
            "routes",
            // funding_arrival(), which a deposit's binding calls (0032).
            "surplus_funding_addresses",
            "transfer_status",
            "transfers",
            "transitions",
            "webhook_condition_urls(id,requester,registered_at)",
            "webhook_deliveries",
            "webhook_secrets(id,requester,created_at)",
            "webhook_transfer_urls(id,requester,transfer_id,url_digest,previous_digest,after_seq,registered_at)",
        ],
    ),
    (
        crate::INGRESS_ROLE,
        "INSERT",
        &[
            "event_log",
            "intake",
            "intake_answers",
            "relayed_instructions",
            "transfers",
            "transitions",
            "webhook_condition_urls",
            "webhook_secrets",
            "webhook_transfer_urls",
        ],
    ),
    (crate::INGRESS_ROLE, "UPDATE", &["transfers(expires_at)"]),
    (
        crate::INGRESS_ROLE,
        "EXECUTE",
        &[
            "bezent_applied_migrations()",
            "bezent_writer_holds(text,oid)",
            "coordinate_lock(text,bigint,bytea,position_kind,bigint)",
            "coordinate_recorded_converted(text,bigint,bytea,position_kind,bigint)",
            "deposit_conversion_record(bigint,bigint,text,bigint,bytea,position_kind,bigint)",
            "deposit_refund_recorded(bigint)",
            "funding_arrival(text,text,text,bigint)",
            "review_entered_from(bigint)",
            "source_bindable(text,text,bigint,bytea,position_kind,bigint)",
        ],
    ),
    // The endpoints: each alone appends what it observes and delivers; the guards of migrations
    // 0034 to 0036 narrow each to its own networks.
    // The Kreivo endpoint alone walks long histories from a final head (migration 0052).
    (
        crate::KREIVO_ENDPOINT_ROLE,
        "SELECT",
        KREIVO_ENDPOINT_SELECT,
    ),
    (
        crate::KREIVO_ENDPOINT_ROLE,
        "INSERT",
        KREIVO_ENDPOINT_INSERT,
    ),
    (crate::KREIVO_ENDPOINT_ROLE, "EXECUTE", ENDPOINT_EXECUTE),
    // Its own login-to-network mapping (migration 0056): read only, to be told why it was refused.
    (crate::EVM_ENDPOINT_ROLE, "SELECT", EVM_ENDPOINT_SELECT),
    (crate::EVM_ENDPOINT_ROLE, "INSERT", EVM_ENDPOINT_INSERT),
    (crate::EVM_ENDPOINT_ROLE, "EXECUTE", ENDPOINT_EXECUTE),
    // The webhook dispatcher (migration 0044): the sealed secrets and URLs, the cursor, the holds
    // and the outbox.
    (
        crate::WEBHOOKS_ROLE,
        "SELECT",
        &[
            "event_log",
            "event_log_head",
            "intake",
            "intake_answers",
            "requester_grants",
            "transfers",
            "webhook_condition_holds",
            "webhook_condition_urls",
            "webhook_cursor",
            "webhook_deliveries",
            "webhook_secrets",
            "webhook_transfer_urls",
        ],
    ),
    (
        crate::WEBHOOKS_ROLE,
        "INSERT",
        &["webhook_condition_holds", "webhook_deliveries"],
    ),
    (
        crate::WEBHOOKS_ROLE,
        "UPDATE",
        &[
            "webhook_cursor(after)",
            "webhook_deliveries(state,attempts,next_attempt_at,leased_until,last_status,last_error,finished_at)",
        ],
    ),
    (crate::WEBHOOKS_ROLE, "DELETE", &["webhook_condition_holds"]),
    (
        crate::WEBHOOKS_ROLE,
        "EXECUTE",
        &["bezent_applied_migrations()"],
    ),
    // The public status route (F-018, T-018-10; migration 0146): one view, which reads the tables
    // with its owner's rights and shows nothing a requester supplied (REQ-ST-8), and nothing else.
    (crate::PUBLIC_ROLE, "SELECT", &["public_status"]),
    (
        crate::PUBLIC_ROLE,
        "EXECUTE",
        &["bezent_applied_migrations()"],
    ),
    // The signer (migration 0012): it reads the intent, the core's order and the prepared bytes,
    // and records the signature. Since 0049 (audit must-fix 2) it also reads which token an
    // order's asset is paid in, and which signing intent a signed transaction is of (a cancel's
    // target), to compare the bytes it decodes with the core's order. Since 0125 (amendment 0022,
    // A1b) it asks whether a pause holds the intent, through a definer function, and reads
    // neither `pauses` nor `transfers`. Since 0154 it reads a network's `backend` too, which its
    // start-up environment check reads (REQ-KY-6). Nothing else (REQ-AR-3).
    (
        crate::SIGNER_ROLE,
        "SELECT",
        &[
            "admitted_tokens",
            "event_log(seq)",
            "intents",
            "networks(network,backend)",
            "prepared_transactions",
            "signatures",
            "signed_transactions(id,intent_id)",
        ],
    ),
    // The alert and pause request of a transaction whose decoded bytes do not answer the core's order
    // (migration 0049, audit must-fix 2): the store admits only those two kinds from it.
    (crate::SIGNER_ROLE, "INSERT", &["event_log", "signatures"]),
    (
        crate::SIGNER_ROLE,
        "EXECUTE",
        &[
            "attempt_gate_open(text,text,text,bytea,integer)",
            "bezent_applied_migrations()",
            "pause_holds_intent(bigint)",
            "statement_place_refusal(text,bigint,bytea,jsonb)",
        ],
    ),
    // Each operator's own login (REQ-GV-5): manual actions and approvals, naming neither who nor
    // when; ledger accounts; reading what a review needs.
    (
        crate::OPERATOR_ROLE,
        "SELECT",
        &[
            "admin_actions",
            "book_quarantine",
            "deposit_conversions",
            "event_log",
            "ledger_accounts",
            "ledger_accounts_listed",
            "manual_actions",
            "manual_approvals",
            "pauses",
            // Migration 0157: the refused deposit requests by the arrival each named; the view
            // reads `intake` and `intake_answers`, which no operator does.
            "refused_deposits",
            "reserve_evaluations",
            "reserve_readings",
            "reserve_statement_abandoned",
            "reserve_statement_objects",
            "reserve_statements",
            "reviews",
            "surplus_funding_addresses",
            "transfer_status",
            "unassociated_arrivals",
        ],
    ),
    (
        crate::OPERATOR_ROLE,
        "INSERT",
        &[
            "ledger_accounts(network,address,kind,reason)",
            "manual_actions(kind,transfer_id,to_state,network,block_number,block_hash,block_time,justification)",
            "manual_approvals(action_id,justification,approved_output_network,approved_output_block_number,approved_output_block_hash,approved_output_position_kind,approved_output_position_index,approved_output_amount)",
        ],
    ),
    (
        crate::OPERATOR_ROLE,
        "EXECUTE",
        &[
            "bezent_applied_migrations()",
            "funding_arrival(text,text,text,bigint)",
            "one_business_day_after(timestamp with time zone)",
            // F-018 (migration 0150, amendment 0031): the two-person lift of the hold on an upgrade
            // of an origin token.
            "operator_approve_token_hold_lift(bigint,text)",
            "operator_approve_unpause(bigint,text)",
            "ops_observables()",
            "operator_pause(text,text,text,text)",
            "operator_record(text,text,jsonb,text)",
            // F-018 (migration 0149, review M3 of PR #139): the release of a directed arrival
            // whose directing contract is not declared, to the refund address it recorded.
            "operator_release_directed_arrival(text,bigint,bytea,position_kind,bigint,text)",
            "operator_request_token_hold_lift(bigint,text)",
            "operator_request_unpause(bigint,text)",
            "source_bindable(text,text,bigint,bytea,position_kind,bigint)",
        ],
    ),
];

/// What the EVM endpoint reads: the endpoints' common tables, its login-to-network mapping
/// (migration 0056), its ranges of tokens it does not admit, the history of admitted tokens and
/// its read anomalies (migration 0152).
const EVM_ENDPOINT_SELECT: &[&str] = &[
    // Migration 0152: every token ever admitted on its network (S1 for a removed token).
    "admitted_token_history",
    "admitted_tokens",
    "assets",
    "endpoint_scopes",
    "event_log",
    "evm_endpoint_networks",
    // Migration 0152: its own read anomalies.
    "evm_read_anomalies",
    "fee_position_readings",
    "final_heads",
    "intents",
    "networks",
    "non_execution_proofs",
    "observation_gaps",
    "observation_outcomes",
    "observation_ranges",
    "observation_watermarks",
    "observations",
    // Migration 0152: the ranges of tokens it does not admit, apart from the watermark.
    "other_token_gaps",
    "other_token_ranges",
    "prepared_transactions",
    "reserve_readings",
    "reserves",
    "signatures",
    "signed_transactions",
];

/// What the EVM endpoint appends: the endpoints' common records, the delivery account's fee
/// position (migration 0110; the Kreivo endpoint's own is `KREIVO_ENDPOINT_INSERT`, migration 0130),
/// the ranges of tokens it does not admit and its read anomalies (migration 0152).
const EVM_ENDPOINT_INSERT: &[&str] = &[
    "event_log",
    "evm_read_anomalies",
    "fee_position_readings",
    "final_heads",
    "non_execution_proofs",
    "observation_outcomes",
    "observation_ranges",
    "observations",
    "other_token_ranges",
    "prepared_transactions",
    "reserve_readings",
    "signed_transactions",
];

/// What the Kreivo endpoint reads: the endpoints' common tables, its walk anchors and its own fee
/// position (migration 0130).
const KREIVO_ENDPOINT_SELECT: &[&str] = &[
    "admitted_tokens",
    "assets",
    "endpoint_scopes",
    "event_log",
    "fee_position_readings",
    "final_heads",
    "intents",
    "networks",
    "non_execution_proofs",
    "observation_gaps",
    "observation_outcomes",
    "observation_ranges",
    "observation_walk_anchors",
    "observation_watermarks",
    "observations",
    "prepared_transactions",
    "reserve_readings",
    "reserves",
    "signatures",
    "signed_transactions",
];

/// What the Kreivo endpoint appends: the endpoints' common records, its walk anchors and the
/// delivery account's fee position (migration 0130).
const KREIVO_ENDPOINT_INSERT: &[&str] = &[
    "event_log",
    "fee_position_readings",
    "final_heads",
    "non_execution_proofs",
    "observation_outcomes",
    "observation_ranges",
    "observation_walk_anchors",
    "observations",
    "prepared_transactions",
    "reserve_readings",
    "signed_transactions",
];

const ENDPOINT_EXECUTE: &[&str] = &[
    "bezent_applied_migrations()",
    "bezent_endpoint_writer(oid)",
    "bezent_evm_endpoint_writer(oid)",
    "bezent_row_network(oid,jsonb)",
    "bezent_writer_holds(text,oid)",
    "observation_kind_for_event(text)",
    "observation_kind_on_network(text,text)",
    "observation_writer_covers(text,oid)",
];

/// `role`'s rows of [`MATRIX`], as sorted (privilege, object) pairs.
pub fn expected(role: &str) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = MATRIX
        .iter()
        .filter(|(r, _, _)| *r == role)
        .flat_map(|(_, privilege, objects)| {
            objects
                .iter()
                .map(move |o| ((*privilege).to_owned(), (*o).to_owned()))
        })
        .collect();
    rows.sort();
    rows
}

/// Every privilege `role` holds in the store `conn` is connected to (a role or a login; what it
/// inherits and what PUBLIC holds included), as sorted (privilege, object) pairs in the form of
/// [`MATRIX`]. Every schema but the server's own is read from the catalogue, so an object added
/// anywhere is covered without a change here: an object outside `public` is named
/// `schema.object`; a privilege on a schema is named `schema <name>` (`USAGE` on `public`, which
/// PUBLIC holds, aside) and one on the database `database` (`CONNECT`, which PUBLIC holds, aside).
pub async fn held(conn: &mut PgConnection, role: &str) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as(HELD).bind(role).fetch_all(conn).await
}

const HELD: &str = "\
WITH rels AS (
    SELECT c.oid, CASE WHEN n.nspname = 'public' THEN c.relname::text
                       ELSE n.nspname || '.' || c.relname END AS relname
    FROM pg_class c
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%'
      AND c.relkind IN ('r', 'v', 'm', 'p', 'f')
), privs(p) AS (
    VALUES ('SELECT'), ('INSERT'), ('UPDATE'), ('DELETE'), ('TRUNCATE'), ('REFERENCES'), ('TRIGGER')
    UNION ALL
    -- PostgreSQL 17 on: VACUUM, REINDEX, LOCK TABLE and the like. An older server refuses the name.
    SELECT 'MAINTAIN' WHERE current_setting('server_version_num')::int >= 170000
), held AS (
    SELECT p, relname AS obj FROM rels, privs WHERE has_table_privilege($1, rels.oid, p)
    UNION ALL
    SELECT p, relname || '(' || string_agg(a.attname::text, ',' ORDER BY a.attnum) || ')'
    FROM rels, privs, pg_attribute a
    WHERE a.attrelid = rels.oid AND a.attnum > 0 AND NOT a.attisdropped
      AND p IN ('SELECT', 'INSERT', 'UPDATE', 'REFERENCES')
      AND NOT has_table_privilege($1, rels.oid, p)
      AND has_column_privilege($1, rels.oid, a.attnum, p)
    GROUP BY p, relname
    UNION ALL
    SELECT s.p, CASE WHEN n.nspname = 'public' THEN c.relname::text
                     ELSE n.nspname || '.' || c.relname END
    FROM pg_class c
    JOIN pg_namespace n ON n.oid = c.relnamespace
    CROSS JOIN (VALUES ('USAGE'), ('SELECT'), ('UPDATE')) AS s(p)
    WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%'
      AND c.relkind = 'S' AND has_sequence_privilege($1, c.oid, s.p)
    UNION ALL
    SELECT 'EXECUTE', f.oid::regprocedure::text FROM pg_proc f
    JOIN pg_namespace n ON n.oid = f.pronamespace
    WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%'
      AND has_function_privilege($1, f.oid, 'EXECUTE')
      AND (f.prosecdef OR NOT EXISTS (
          SELECT 1 FROM aclexplode(coalesce(f.proacl, acldefault('f', f.proowner))) a
          WHERE a.grantee = 0 AND a.privilege_type = 'EXECUTE'))
    UNION ALL
    SELECT s.p, 'schema ' || n.nspname FROM pg_namespace n
    CROSS JOIN (VALUES ('USAGE'), ('CREATE')) AS s(p)
    WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%'
      AND has_schema_privilege($1, n.oid, s.p)
      AND NOT (n.nspname = 'public' AND s.p = 'USAGE')
    UNION ALL
    SELECT s.p, 'database' FROM (VALUES ('CREATE'), ('TEMPORARY')) AS s(p)
    WHERE has_database_privilege($1, current_database(), s.p)
)
SELECT p, obj FROM held ORDER BY 1, 2";

/// Every grant in the store's catalogue that the matrix does not account for, as readable lines,
/// sorted; the store test asserts there is none (review S3 of PR #56). It reads every relation
/// (tables, views, sequences), column (review S3b), function and schema of every schema but the server's own, and the
/// database itself, from their access lists, so an object added later is covered without a change
/// here. A grant is accounted for when its grantee is the object's owner, or one of [`ROLES`]
/// (whose privileges [`held`] compares with [`MATRIX`]), or PUBLIC holding `USAGE` on the schema
/// `public`, `CONNECT` on the database, or `EXECUTE` on a function that runs with the caller's
/// privileges and is a [`PUBLIC_FUNCTIONS`] one or a trigger function (which only its trigger
/// calls). Any other grantee (a login, a `pg_*` role, a role the matrix does not name) and any
/// default privilege (`ALTER DEFAULT PRIVILEGES`) is listed.
pub async fn stray_grants(conn: &mut PgConnection) -> sqlx::Result<Vec<String>> {
    stray_grants_beyond(conn, None).await
}

/// An external login that only reads, as a deployment declares it: `CONNECT` on the store's
/// database, `USAGE` on one schema, `SELECT` on the named views of it and `EXECUTE` on one function
/// of it. Names are exact: there is no pattern, and nothing stands for "all of the schema".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredReader {
    /// The login's name.
    pub login: String,
    /// The schema.
    pub schema: String,
    /// The views of the schema, without the schema's name.
    pub views: Vec<String>,
    /// The function of the schema, without the schema's name and with its argument types:
    /// `name()` or `name(integer,text)`.
    pub function: String,
}

/// [`stray_grants`], accounting also for `reader`'s declared grants: exactly those, none of them
/// with grant option. A grant of the reader's beyond them is listed like anyone else's.
pub async fn stray_grants_beyond(
    conn: &mut PgConnection,
    reader: Option<&DeclaredReader>,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(STRAY)
        .bind(ROLES)
        .bind(PUBLIC_FUNCTIONS)
        .bind(reader.map(|r| r.login.as_str()))
        .bind(reader.map(|r| r.schema.as_str()))
        .bind(reader.map_or(&[][..], |r| &r.views[..]))
        .bind(reader.map(|r| r.function.as_str()))
        .fetch_all(conn)
        .await
}

const STRAY: &str = "\
WITH objs AS (
    SELECT 'relation ' || c.oid::regclass::text AS obj, c.relowner AS owner,
           '{}'::text[] AS public_ok,
           CASE WHEN c.relkind = 'v' AND n.nspname = $4 AND c.relname::text = ANY ($5)
                THEN ARRAY['SELECT'] ELSE '{}'::text[] END AS reader_ok,
           aclexplode(coalesce(c.relacl,
                               acldefault((CASE WHEN c.relkind = 'S' THEN 's' ELSE 'r' END)::\"char\",
                                          c.relowner))) AS a
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%'
      AND c.relkind IN ('r', 'v', 'm', 'p', 'f', 'S')
    UNION ALL
    SELECT 'column ' || c.oid::regclass::text || '.' || quote_ident(a.attname::text), c.relowner,
           '{}'::text[], '{}'::text[], aclexplode(a.attacl)
    FROM pg_attribute a
    JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%'
      AND a.attnum > 0 AND NOT a.attisdropped AND a.attacl IS NOT NULL
    UNION ALL
    SELECT 'function ' || f.oid::regprocedure::text, f.proowner,
           CASE WHEN NOT f.prosecdef
                     AND (f.prorettype = 'trigger'::regtype
                          OR f.oid::regprocedure::text = ANY ($2))
                THEN ARRAY['EXECUTE'] ELSE '{}'::text[] END,
           CASE WHEN n.nspname = $4 AND f.prokind = 'f'
                     AND f.proname::text || '(' || coalesce((
                             SELECT string_agg(format_type(t.type, NULL), ',' ORDER BY t.ord)
                             FROM unnest(f.proargtypes::oid[]) WITH ORDINALITY AS t(type, ord)), '')
                         || ')' = $6
                THEN ARRAY['EXECUTE'] ELSE '{}'::text[] END,
           aclexplode(coalesce(f.proacl, acldefault('f', f.proowner)))
    FROM pg_proc f JOIN pg_namespace n ON n.oid = f.pronamespace
    WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%'
    UNION ALL
    SELECT 'schema ' || n.nspname, n.nspowner,
           CASE WHEN n.nspname = 'public' THEN ARRAY['USAGE'] ELSE '{}'::text[] END,
           CASE WHEN n.nspname = $4 THEN ARRAY['USAGE'] ELSE '{}'::text[] END,
           aclexplode(coalesce(n.nspacl, acldefault('n', n.nspowner)))
    FROM pg_namespace n
    WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%'
    UNION ALL
    SELECT 'database', d.datdba, ARRAY['CONNECT'], ARRAY['CONNECT'],
           aclexplode(coalesce(d.datacl, acldefault('d', d.datdba)))
    FROM pg_database d WHERE d.datname = current_database()
)
SELECT obj || ': ' || (a).privilege_type || ' to '
       || CASE WHEN (a).grantee = 0 THEN 'PUBLIC' ELSE pg_get_userbyid((a).grantee)::text END
       || CASE WHEN (a).is_grantable AND pg_get_userbyid((a).grantee)::text = $3
               THEN ' WITH GRANT OPTION' ELSE '' END
FROM objs
WHERE (a).grantee <> owner
  AND NOT ((a).grantee <> 0 AND pg_get_userbyid((a).grantee)::text = ANY ($1))
  AND NOT ((a).grantee = 0 AND (a).privilege_type = ANY (public_ok))
  AND NOT ($3::text IS NOT NULL AND (a).grantee <> 0 AND pg_get_userbyid((a).grantee)::text = $3
           AND (a).privilege_type = ANY (reader_ok) AND NOT (a).is_grantable)
UNION ALL
SELECT 'default privileges of ' || pg_get_userbyid(d.defaclrole)::text || ' on '
       || d.defaclobjtype::text || ': ' || d.defaclacl::text
FROM pg_default_acl d
ORDER BY 1";

/// Every role that reaches one of [`ROLES`] through a membership and is neither one of them nor
/// one of `logins` (each a role that can log in), as readable lines, sorted; the store test asserts
/// there is none (review S3b of PR #56). Memberships are followed transitively, so a role granted
/// an expected login (and through it the login's store role) is listed too. The memberships among
/// [`ROLES`] themselves (the marks) are the role-edges test's.
pub async fn stray_members(
    conn: &mut PgConnection,
    logins: &[String],
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(STRAY_MEMBERS)
        .bind(ROLES)
        .bind(logins)
        .fetch_all(conn)
        .await
}

const STRAY_MEMBERS: &str = "\
WITH RECURSIVE reach(member, via) AS (
    SELECT m.member, g.rolname::text FROM pg_auth_members m
    JOIN pg_roles g ON g.oid = m.roleid
    WHERE g.rolname = ANY ($1)
    UNION
    SELECT m.member, r.via FROM pg_auth_members m JOIN reach r ON m.roleid = r.member
)
SELECT DISTINCT u.rolname::text || ' reaches ' || r.via
FROM reach r JOIN pg_roles u ON u.oid = r.member
WHERE NOT (u.rolname = ANY ($1))
  AND NOT (u.rolcanlogin AND u.rolname = ANY ($2))
ORDER BY 1";

/// The one member of `pg_maintain` a server may have: the administrators' role a managed server
/// (AWS RDS) comes with.
pub const MANAGED_ADMIN: &str = "rds_superuser";

/// Every member of `pg_maintain` but [`MANAGED_ADMIN`], as readable lines, sorted. The role holds
/// `MAINTAIN` on every table (PostgreSQL 17 on) and its members show in no table's grants. None on
/// an older server, which has no such role.
pub async fn stray_maintainers(conn: &mut PgConnection) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT DISTINCT u.rolname::text || ' is a member of pg_maintain' \
         FROM pg_auth_members m \
         JOIN pg_roles g ON g.oid = m.roleid JOIN pg_roles u ON u.oid = m.member \
         WHERE g.rolname = 'pg_maintain' AND u.rolname <> $1 ORDER BY 1",
    )
    .bind(MANAGED_ADMIN)
    .fetch_all(conn)
    .await
}

/// The functions of the schema that PUBLIC may call and that run with the caller's privileges,
/// trigger functions aside (they cannot be called but by their trigger), sorted; the store test asserts they are [`PUBLIC_FUNCTIONS`]. A `SECURITY DEFINER` function
/// PUBLIC may call shows in every role's [`held`] rows instead.
pub async fn public_functions(conn: &mut PgConnection) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT f.oid::regprocedure::text FROM pg_proc f \
         JOIN pg_namespace n ON n.oid = f.pronamespace \
         WHERE n.nspname = 'public' AND NOT f.prosecdef \
           AND f.prorettype <> 'trigger'::regtype \
           AND EXISTS (SELECT 1 FROM aclexplode(coalesce(f.proacl, acldefault('f', f.proowner))) a \
                       WHERE a.grantee = 0 AND a.privilege_type = 'EXECUTE') \
         ORDER BY 1",
    )
    .fetch_all(conn)
    .await
}
