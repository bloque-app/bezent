// Copyright (c) 2026 Pagos Cube LLC
// SPDX-License-Identifier: GPL-3.0-or-later
//! `bezent-migrate` and the external read-only login its configuration may declare (`[reader]`;
//! `REQ-AR-3`): the grants check accepts exactly the declared grants and nothing else, and looks at
//! the login itself. Each test runs in a fresh database on `DATABASE_URL`'s server, whose login is a
//! superuser. The names are examples.

use std::path::PathBuf;
use std::process::Command;

use bezent_migrate::apply;
use bezent_store::MIGRATOR;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

/// Roles belong to the server, not to a test's database: one test at a time.
static SERVER_ROLES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const READER: &str = "migrate_test_reader";
const OTHER: &str = "migrate_test_reader_other";

const DECLARED: &str = "[reader]\nlogin = \"migrate_test_reader\"\nschema = \"example\"\n\
                        views = [\"alpha\", \"beta\"]\nfunction = \"summary(integer,text)\"\n";

async fn exec(pool: &PgPool, sql: &str) {
    sqlx::raw_sql(sql)
        .execute(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// A migrated store with a schema of two views and a function, and the reader that holds exactly
/// what `DECLARED` says.
struct Fixture {
    pool: PgPool,
    database: String,
    owner: String,
    dir: PathBuf,
}

impl Fixture {
    async fn new(pool: PgPool, tag: &str) -> Self {
        apply(&pool, &MIGRATOR).await.unwrap();
        cleanup(&pool).await;
        let options = pool.connect_options();
        let database = options.get_database().unwrap().to_owned();
        exec(
            &pool,
            &format!(
                "CREATE SCHEMA example; \
                 CREATE VIEW example.alpha AS SELECT 1 AS x; \
                 CREATE VIEW example.beta AS SELECT 1 AS x; \
                 CREATE FUNCTION example.summary(n integer, t text, OUT a integer) \
                     LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog AS 'SELECT 1'; \
                 REVOKE EXECUTE ON FUNCTION example.summary(integer, text) FROM PUBLIC; \
                 CREATE ROLE {READER} LOGIN VALID UNTIL '2999-01-01'; \
                 GRANT CONNECT ON DATABASE \"{database}\" TO {READER}; \
                 GRANT USAGE ON SCHEMA example TO {READER}; \
                 GRANT SELECT ON example.alpha, example.beta TO {READER}; \
                 GRANT EXECUTE ON FUNCTION example.summary(integer, text) TO {READER}"
            ),
        )
        .await;
        let owner = options.get_username().to_owned();
        let password = std::env::var("DATABASE_URL")
            .ok()
            .and_then(|u| {
                let (_, rest) = u.split_once("://")?;
                let (userinfo, _) = rest.split_once('@')?;
                userinfo.split_once(':').map(|(_, p)| p.to_owned())
            })
            .unwrap_or_else(|| "unused".to_owned());
        let dir = std::env::temp_dir().join(format!(
            "bezent-migrate-reader-{tag}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("login"), &owner).unwrap();
        std::fs::write(dir.join("password"), &password).unwrap();
        Self {
            pool,
            database,
            owner,
            dir,
        }
    }

    /// `bezent-migrate --config <file> --check`, with `reader` appended to the file: the exit status
    /// and everything printed. Every other login of the server is named as this deployment's.
    async fn check(&self, reader: &str) -> (Option<i32>, String) {
        let options = self.pool.connect_options();
        let logins: Vec<String> = sqlx::query_scalar(
            "SELECT rolname::text FROM pg_roles WHERE rolcanlogin AND rolname <> ALL ($1)",
        )
        .bind([READER, OTHER].as_slice())
        .fetch_all(&self.pool)
        .await
        .unwrap();
        let config = self.dir.join("migrate.toml");
        std::fs::write(
            &config,
            format!(
                "[store]\nhost = \"{}\"\nport = {}\ndatabase = \"{}\"\nsslmode = \"disable\"\n\
                 login = {{ file = \"login\" }}\npassword = {{ file = \"password\" }}\n{reader}",
                options.get_host(),
                options.get_port(),
                self.database,
            ),
        )
        .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_bezent-migrate"));
        command.arg("--config").arg(&config).arg("--check");
        for l in &logins {
            command.arg("--login").arg(l);
        }
        let out = command.output().expect("run bezent-migrate");
        (
            out.status.code(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    }

    async fn clean(&self) {
        let (code, text) = self.check(DECLARED).await;
        assert_eq!(code, Some(0), "{text}");
        assert!(text.contains("grants: as the release means them"), "{text}");
    }

    /// For each case: after `change`, the check ends in 5 and says `line`; after `undo`, it is
    /// clean again. `{db}` and `{owner}` in the SQL and the line are the database and its owner.
    async fn each_is_a_finding(&self, cases: &[(&str, &str, &str)]) {
        self.clean().await;
        let fill = |s: &str| {
            s.replace("{db}", &self.database)
                .replace("{owner}", &self.owner)
        };
        for (change, line, undo) in cases {
            exec(&self.pool, &fill(change)).await;
            let (code, text) = self.check(DECLARED).await;
            exec(&self.pool, &fill(undo)).await;
            assert_eq!(code, Some(5), "{change}: {text}");
            assert!(text.contains(&fill(line)), "{change}: {line}: {text}");
            self.clean().await;
        }
    }

    async fn end(self) {
        cleanup(&self.pool).await;
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// Drops the tests' roles, and first whatever a test that failed left them in its own database.
async fn cleanup(pool: &PgPool) {
    for role in [READER, OTHER] {
        let databases: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT d.datname::text FROM pg_shdepend s \
             JOIN pg_database d ON d.oid = s.dbid JOIN pg_roles r ON r.oid = s.refobjid \
             WHERE s.refclassid = 'pg_authid'::regclass AND r.rolname = $1",
        )
        .bind(role)
        .fetch_all(pool)
        .await
        .unwrap();
        for database in databases {
            let there = PgPoolOptions::new()
                .max_connections(1)
                .connect_with((*pool.connect_options()).clone().database(&database))
                .await
                .unwrap();
            exec(&there, &format!("DROP OWNED BY {role}")).await;
            there.close().await;
        }
        exec(
            pool,
            &format!(
                "DO $$ BEGIN IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{role}') THEN \
                   DROP OWNED BY {role}; DROP ROLE {role}; END IF; END $$"
            ),
        )
        .await;
    }
}

#[sqlx::test]
async fn req_ar_3_with_no_reader_declared_the_login_is_a_stray(pool: PgPool) {
    let _roles = SERVER_ROLES.lock().await;
    let f = Fixture::new(pool, "none").await;
    let (code, text) = f.check("").await;
    assert_eq!(code, Some(5), "{text}");
    for line in [
        format!("database: CONNECT to {READER}"),
        format!("schema example: USAGE to {READER}"),
        format!("relation example.alpha: SELECT to {READER}"),
        format!("relation example.beta: SELECT to {READER}"),
        format!("function example.summary(integer,text): EXECUTE to {READER}"),
    ] {
        assert!(text.contains(&line), "{line}: {text}");
    }
    f.end().await;
}

#[sqlx::test]
async fn req_ar_3_the_declared_grants_are_accepted_and_no_other_grant(pool: PgPool) {
    let _roles = SERVER_ROLES.lock().await;
    let f = Fixture::new(pool, "grants").await;
    f.each_is_a_finding(&[
        (
            "CREATE VIEW example.gamma AS SELECT 1 AS x; \
             GRANT SELECT ON example.gamma TO migrate_test_reader",
            "relation example.gamma: SELECT to migrate_test_reader",
            "DROP VIEW example.gamma",
        ),
        (
            "GRANT SELECT ON transfers TO migrate_test_reader",
            "relation transfers: SELECT to migrate_test_reader",
            "REVOKE SELECT ON transfers FROM migrate_test_reader",
        ),
        (
            "GRANT SELECT (bridge_reference) ON transfers TO migrate_test_reader",
            "column transfers.bridge_reference: SELECT to migrate_test_reader",
            "REVOKE SELECT (bridge_reference) ON transfers FROM migrate_test_reader",
        ),
        (
            "GRANT INSERT ON example.alpha TO migrate_test_reader",
            "relation example.alpha: INSERT to migrate_test_reader",
            "REVOKE INSERT ON example.alpha FROM migrate_test_reader",
        ),
        (
            "GRANT SELECT ON example.alpha TO migrate_test_reader WITH GRANT OPTION",
            "relation example.alpha: SELECT to migrate_test_reader WITH GRANT OPTION",
            "REVOKE GRANT OPTION FOR SELECT ON example.alpha FROM migrate_test_reader",
        ),
        (
            "CREATE FUNCTION example.summary(n integer) RETURNS integer LANGUAGE sql AS 'SELECT 1'; \
             REVOKE EXECUTE ON FUNCTION example.summary(integer) FROM PUBLIC; \
             GRANT EXECUTE ON FUNCTION example.summary(integer) TO migrate_test_reader",
            "function example.summary(integer): EXECUTE to migrate_test_reader",
            "DROP FUNCTION example.summary(integer)",
        ),
        (
            "GRANT CREATE ON SCHEMA example TO migrate_test_reader",
            "schema example: CREATE to migrate_test_reader",
            "REVOKE CREATE ON SCHEMA example FROM migrate_test_reader",
        ),
        (
            "CREATE SCHEMA example_two; GRANT USAGE ON SCHEMA example_two TO migrate_test_reader",
            "schema example_two: USAGE to migrate_test_reader",
            "DROP SCHEMA example_two",
        ),
        (
            "GRANT TEMPORARY ON DATABASE \"{db}\" TO migrate_test_reader",
            "database: TEMPORARY to migrate_test_reader",
            "REVOKE TEMPORARY ON DATABASE \"{db}\" FROM migrate_test_reader",
        ),
        // Grants the catalogue-wide query does not read.
        (
            "GRANT CONNECT ON DATABASE template1 TO migrate_test_reader",
            "the declared reader migrate_test_reader holds another grant: database template1",
            "REVOKE CONNECT ON DATABASE template1 FROM migrate_test_reader",
        ),
        (
            "CREATE TYPE example.mood AS ENUM ('a'); \
             GRANT USAGE ON TYPE example.mood TO migrate_test_reader",
            "the declared reader migrate_test_reader holds another grant: type example.mood",
            "DROP TYPE example.mood",
        ),
        (
            "GRANT EXECUTE ON FUNCTION pg_catalog.pg_read_file(text) TO migrate_test_reader",
            "the declared reader migrate_test_reader holds another grant: function pg_read_file(text)",
            "REVOKE EXECUTE ON FUNCTION pg_catalog.pg_read_file(text) FROM migrate_test_reader",
        ),
        // A table under a declared view's name is not that view.
        (
            "DROP VIEW example.beta; CREATE TABLE example.beta (x integer); \
             GRANT SELECT ON example.beta TO migrate_test_reader",
            "relation example.beta: SELECT to migrate_test_reader",
            "DROP TABLE example.beta; CREATE VIEW example.beta AS SELECT 1 AS x; \
             GRANT SELECT ON example.beta TO migrate_test_reader",
        ),
    ])
    .await;
    f.end().await;
}

/// `MAINTAIN` exists from PostgreSQL 17 on: `VACUUM`, `REINDEX`, `LOCK TABLE` and the like. The
/// release gives it to nobody, the declared reader and the store's own roles included.
#[sqlx::test]
async fn req_ar_3_maintain_is_nobodys(pool: PgPool) {
    let _roles = SERVER_ROLES.lock().await;
    let version: i32 = sqlx::query_scalar("SELECT current_setting('server_version_num')::int")
        .fetch_one(&pool)
        .await
        .unwrap();
    if version < 170_000 {
        eprintln!("skipped: PostgreSQL {version} has no MAINTAIN privilege");
        return;
    }
    let f = Fixture::new(pool, "maintain").await;
    f.each_is_a_finding(&[
        (
            "GRANT MAINTAIN ON transfers TO migrate_test_reader",
            "relation transfers: MAINTAIN to migrate_test_reader",
            "REVOKE MAINTAIN ON transfers FROM migrate_test_reader",
        ),
        (
            "GRANT MAINTAIN ON example.alpha TO migrate_test_reader",
            "relation example.alpha: MAINTAIN to migrate_test_reader",
            "REVOKE MAINTAIN ON example.alpha FROM migrate_test_reader",
        ),
        (
            "GRANT MAINTAIN ON transfers TO PUBLIC",
            "relation transfers: MAINTAIN to PUBLIC",
            "REVOKE MAINTAIN ON transfers FROM PUBLIC",
        ),
        (
            "GRANT MAINTAIN ON transfers TO bezent_ingress",
            "bezent_ingress's privileges are not its rows of the grant matrix",
            "REVOKE MAINTAIN ON transfers FROM bezent_ingress",
        ),
        (
            "GRANT pg_maintain TO migrate_test_reader",
            "migrate_test_reader is a member of pg_maintain",
            "REVOKE pg_maintain FROM migrate_test_reader",
        ),
        (
            "GRANT pg_maintain TO bezent_ingress",
            "bezent_ingress is a member of pg_maintain",
            "REVOKE pg_maintain FROM bezent_ingress",
        ),
        (
            "CREATE ROLE rds_superuser_too; GRANT pg_maintain TO rds_superuser_too",
            "rds_superuser_too is a member of pg_maintain",
            "DROP ROLE rds_superuser_too",
        ),
    ])
    .await;
    // The administrators' role of a managed server is the one member accepted, by its exact name.
    exec(
        &f.pool,
        "CREATE ROLE rds_superuser; GRANT pg_maintain TO rds_superuser WITH ADMIN OPTION",
    )
    .await;
    let (code, text) = f.check(DECLARED).await;
    exec(&f.pool, "DROP ROLE rds_superuser").await;
    assert_eq!(code, Some(0), "{text}");
    f.end().await;
}

#[sqlx::test]
async fn req_ar_3_the_declared_reader_is_a_plain_login_that_expires(pool: PgPool) {
    let _roles = SERVER_ROLES.lock().await;
    let f = Fixture::new(pool, "attributes").await;
    f.each_is_a_finding(&[
        (
            "ALTER ROLE migrate_test_reader SUPERUSER",
            "the declared reader migrate_test_reader is a superuser",
            "ALTER ROLE migrate_test_reader NOSUPERUSER",
        ),
        (
            "ALTER ROLE migrate_test_reader CREATEROLE",
            "the declared reader migrate_test_reader can create roles",
            "ALTER ROLE migrate_test_reader NOCREATEROLE",
        ),
        (
            "ALTER ROLE migrate_test_reader CREATEDB",
            "the declared reader migrate_test_reader can create databases",
            "ALTER ROLE migrate_test_reader NOCREATEDB",
        ),
        (
            "ALTER ROLE migrate_test_reader REPLICATION",
            "the declared reader migrate_test_reader can replicate",
            "ALTER ROLE migrate_test_reader NOREPLICATION",
        ),
        (
            "ALTER ROLE migrate_test_reader BYPASSRLS",
            "the declared reader migrate_test_reader bypasses row security",
            "ALTER ROLE migrate_test_reader NOBYPASSRLS",
        ),
        (
            "ALTER ROLE migrate_test_reader VALID UNTIL 'infinity'",
            "the declared reader migrate_test_reader has no expiry date",
            "ALTER ROLE migrate_test_reader VALID UNTIL '2999-01-01'",
        ),
    ])
    .await;
    // A login made with no expiry at all.
    exec(
        &f.pool,
        &format!("DROP OWNED BY {READER}; DROP ROLE {READER}; CREATE ROLE {READER} LOGIN"),
    )
    .await;
    let (code, text) = f.check(DECLARED).await;
    assert_eq!(code, Some(5), "{text}");
    assert!(text.contains("has no expiry date"), "{text}");
    f.end().await;
}

#[sqlx::test]
async fn req_ar_3_the_declared_reader_owns_nothing_and_has_one_membership_at_most(pool: PgPool) {
    let _roles = SERVER_ROLES.lock().await;
    let f = Fixture::new(pool, "members").await;
    exec(&f.pool, &format!("CREATE ROLE {OTHER} NOLOGIN")).await;
    // What PostgreSQL 16 records of a role that creates another is accepted: the owner, with ADMIN
    // and neither INHERIT nor SET.
    exec(
        &f.pool,
        &format!(
            "GRANT {READER} TO \"{}\" WITH ADMIN TRUE, INHERIT FALSE, SET FALSE",
            f.owner
        ),
    )
    .await;
    f.each_is_a_finding(&[
        (
            "GRANT migrate_test_reader TO \"{owner}\" WITH INHERIT TRUE",
            "{owner} is a member of the declared reader migrate_test_reader",
            "GRANT migrate_test_reader TO \"{owner}\" WITH INHERIT FALSE",
        ),
        (
            "GRANT migrate_test_reader TO \"{owner}\" WITH SET TRUE",
            "{owner} is a member of the declared reader migrate_test_reader",
            "GRANT migrate_test_reader TO \"{owner}\" WITH SET FALSE",
        ),
        (
            "GRANT migrate_test_reader TO \"{owner}\" WITH ADMIN FALSE",
            "{owner} is a member of the declared reader migrate_test_reader",
            "GRANT migrate_test_reader TO \"{owner}\" WITH ADMIN TRUE",
        ),
        (
            "GRANT migrate_test_reader TO migrate_test_reader_other \
             WITH ADMIN TRUE, INHERIT FALSE, SET FALSE",
            "migrate_test_reader_other is a member of the declared reader migrate_test_reader",
            "REVOKE migrate_test_reader FROM migrate_test_reader_other",
        ),
        (
            "GRANT pg_read_all_data TO migrate_test_reader",
            "the declared reader migrate_test_reader is a member of pg_read_all_data",
            "REVOKE pg_read_all_data FROM migrate_test_reader",
        ),
        (
            "GRANT migrate_test_reader_other TO migrate_test_reader WITH INHERIT FALSE, SET FALSE",
            "the declared reader migrate_test_reader is a member of migrate_test_reader_other",
            "REVOKE migrate_test_reader_other FROM migrate_test_reader",
        ),
        (
            "ALTER VIEW example.alpha OWNER TO migrate_test_reader",
            "the declared reader migrate_test_reader owns view example.alpha",
            "ALTER VIEW example.alpha OWNER TO \"{owner}\"; \
             GRANT SELECT ON example.alpha TO migrate_test_reader",
        ),
        (
            "CREATE TYPE example.mood AS ENUM ('a'); \
             ALTER TYPE example.mood OWNER TO migrate_test_reader",
            "the declared reader migrate_test_reader owns type example.mood",
            "DROP TYPE example.mood",
        ),
    ])
    .await;
    f.end().await;
}

#[sqlx::test]
async fn req_ar_3_a_declared_reader_that_does_not_exist_is_one_line_and_no_finding(pool: PgPool) {
    let _roles = SERVER_ROLES.lock().await;
    let f = Fixture::new(pool, "absent").await;
    exec(
        &f.pool,
        &format!("DROP OWNED BY {READER}; DROP ROLE {READER}"),
    )
    .await;
    let (code, text) = f.check(DECLARED).await;
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("grants: the declared reader migrate_test_reader does not exist\n"),
        "{text}"
    );
    f.end().await;
}
