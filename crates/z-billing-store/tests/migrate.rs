//! The production upgrade path (`z_billing_store::migrate`) against fresh
//! databases on a disposable PostgreSQL server, one per test, in the states
//! production could be in. Never point `DATABASE_URL` at a real database.

use std::borrow::Cow;
use std::collections::BTreeSet;

use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection, PgPool};
use z_billing_store::migrate::{
    self, diagnosis::ChecksumMatch, inspect::Records, plan::Refusal, snapshot, Action, Fact,
    RecordState, Report, UpgradeError, MIGRATOR,
};

const STRIPE_TEST_MODE: i64 = 17;
const BILLING_CATALOG: i64 = 18;

/// 0003 as it was first committed (636352e), before two columns were added to it.
const ORIGINAL_0003: &str =
    "-- Add timestamp columns for tracking one-time signup grant and daily credit grants.
-- These enable idempotent grant operations without scanning transaction history.

ALTER TABLE accounts ADD COLUMN signup_grant_at TIMESTAMPTZ;
ALTER TABLE accounts ADD COLUMN last_daily_grant_at TIMESTAMPTZ;
";

/// Billing rows of every kind the tables before 0017 hold.
const BILLING_ROWS: [&str; 8] = [
    "INSERT INTO accounts (user_id, balance_cents, lifetime_purchased_cents) \
     VALUES ('00000000-0000-0000-0000-000000000001', 1234, 5000)",
    "INSERT INTO credit_transactions (id, user_id, amount_cents, transaction_type, balance_after_cents, description) \
     VALUES ('tx1', '00000000-0000-0000-0000-000000000001', 5000, 'purchase', 5000, 'bought')",
    "INSERT INTO compat_customers (zero_user_id, stripe_customer_id) VALUES ('u1', 'cus_1'), ('u2', NULL)",
    "INSERT INTO compat_subscriptions (zero_user_id, type, status) VALUES ('u1', 'ZERO', 'active')",
    "INSERT INTO compat_credit_checkouts (session_id, owner_id, credit_units, amount_minor, currency) \
     VALUES ('cs_1', 'u1', 500, 500, 'usd')",
    "INSERT INTO compat_credit_ledger (owner_id, credit_units, session_id, payment_intent) \
     VALUES ('u1', 500, 'cs_1', 'pi_c')",
    "INSERT INTO compat_orders (user_id, product, stripe_payment_intent_id, amount_cents, wallet_address, status) \
     SELECT billing_id, 'pack', 'pi_1', 100, '0xabc', 'paid' FROM compat_customers WHERE zero_user_id = 'u1'",
    "INSERT INTO wilder_packs_autobuys (zero_user_id, wallet_address, payment_type, packs_per_period, frequency, next_run_at) \
     VALUES ('u1', '0xabc', 'wild', 1, 'daily', '2026-12-01T00:00:00Z')",
];

/// Tables whose rows the upgrade must leave as they are.
const BILLING_TABLES: [&str; 8] = [
    "accounts",
    "credit_transactions",
    "compat_customers",
    "compat_subscriptions",
    "compat_credit_checkouts",
    "compat_credit_ledger",
    "compat_orders",
    "wilder_packs_autobuys",
];

/// A fresh database on the disposable server.
struct TestDb {
    admin: PgPool,
    name: String,
    pool: PgPool,
    options: PgConnectOptions,
}

impl TestDb {
    async fn new() -> Self {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL names a disposable server");
        let admin = PgPool::connect(&url).await.unwrap();
        let name = format!("zpay_migrate_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
        let options = url.parse::<PgConnectOptions>().unwrap().database(&name);
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options.clone())
            .await
            .unwrap();
        Self {
            admin,
            name,
            pool,
            options,
        }
    }

    async fn connect(&self) -> PgConnection {
        PgConnection::connect_with(&self.options).await.unwrap()
    }

    async fn upgrade(&self) -> Result<Report, UpgradeError> {
        migrate::upgrade(&mut self.connect().await, false).await
    }

    async fn execute(&self, sql: &str) {
        sqlx::raw_sql(sql).execute(&self.pool).await.unwrap();
    }

    /// Run migrations' SQL by hand, as psql would: no records.
    async fn run_by_hand(&self, versions: impl Fn(i64) -> bool) {
        for migration in MIGRATOR.iter().filter(|m| versions(m.version)) {
            self.execute(&migration.sql).await;
        }
    }

    /// Run migrations with sqlx's migrator, which records them.
    async fn run_with_sqlx(&self, migrations: Vec<Migration>) {
        let mut migrator: Migrator = sqlx::migrate!("./migrations");
        migrator.migrations = migrations.into();
        migrator.run(&self.pool).await.unwrap();
    }

    async fn facts(&self) -> BTreeSet<Fact> {
        snapshot(&mut self.connect().await, "public").await.unwrap()
    }

    async fn has_record_table(&self) -> bool {
        sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn recorded_versions(&self) -> Vec<i64> {
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success ORDER BY version")
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    /// Every row of the billing tables, as text.
    async fn billing_rows(&self) -> String {
        let mut digest = Vec::new();
        for table in BILLING_TABLES {
            let rows: String = sqlx::query_scalar(&format!(
                "SELECT coalesce(string_agg(t::text, '|' ORDER BY t::text), '') FROM {table} t"
            ))
            .fetch_one(&self.pool)
            .await
            .unwrap();
            digest.push(format!("{table}: {rows}"));
        }
        digest.join("\n")
    }

    /// sqlx's own migrator must accept the records the upgrade leaves.
    async fn sqlx_accepts_the_records(&self) {
        MIGRATOR.run(&self.pool).await.unwrap();
    }

    async fn finish(self) {
        self.pool.close().await;
        sqlx::query(&format!("DROP DATABASE {} WITH (FORCE)", self.name))
            .execute(&self.admin)
            .await
            .unwrap();
    }
}

fn migrations_where(keep: impl Fn(i64) -> bool) -> Vec<Migration> {
    MIGRATOR
        .iter()
        .filter(|m| keep(m.version))
        .cloned()
        .collect()
}

/// The schema every migration produces, read from a database sqlx migrated.
async fn expected_facts() -> BTreeSet<Fact> {
    let db = TestDb::new().await;
    db.run_with_sqlx(migrations_where(|_| true)).await;
    let facts = db.facts().await;
    db.finish().await;
    facts
}

fn actions(report: &Report) -> Vec<(i64, Action)> {
    report
        .outcomes
        .iter()
        .map(|o| (o.version, o.action.clone()))
        .collect()
}

/// `action` for the listed versions, `otherwise` for the rest.
fn expect(only: &[i64], action: &Action, otherwise: &Action) -> Vec<(i64, Action)> {
    MIGRATOR
        .iter()
        .map(|m| {
            let chosen = if only.contains(&m.version) {
                action
            } else {
                otherwise
            };
            (m.version, chosen.clone())
        })
        .collect()
}

fn all_versions() -> Vec<i64> {
    MIGRATOR.iter().map(|m| m.version).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn an_empty_database_gets_every_migration_once() {
    let db = TestDb::new().await;
    let report = db.upgrade().await.unwrap();
    assert_eq!(
        actions(&report),
        expect(&[], &Action::Applied, &Action::Applied)
    );
    assert!(report.committed);
    assert_eq!(db.recorded_versions().await, all_versions());
    assert_eq!(db.facts().await, expected_facts().await);

    let again = db.upgrade().await.unwrap();
    assert_eq!(
        actions(&again),
        expect(&[], &Action::AlreadyRecorded, &Action::AlreadyRecorded)
    );
    db.sqlx_accepts_the_records().await;
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn a_database_migrated_by_sqlx_through_0016_gets_0017_and_0018() {
    let db = TestDb::new().await;
    db.run_with_sqlx(migrations_where(|v| v < STRIPE_TEST_MODE))
        .await;
    for statement in BILLING_ROWS {
        db.execute(statement).await;
    }
    let before = db.billing_rows().await;

    let report = db.upgrade().await.unwrap();
    assert_eq!(
        actions(&report),
        expect(
            &[STRIPE_TEST_MODE, BILLING_CATALOG],
            &Action::Applied,
            &Action::AlreadyRecorded
        )
    );
    assert_eq!(
        db.billing_rows().await,
        before,
        "billing rows are untouched"
    );
    assert_eq!(db.facts().await, expected_facts().await);
    db.sqlx_accepts_the_records().await;
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn tables_created_by_hand_without_any_record_are_adopted() {
    let db = TestDb::new().await;
    db.run_by_hand(|v| v < STRIPE_TEST_MODE).await;
    assert!(!db.has_record_table().await);
    for statement in BILLING_ROWS {
        db.execute(statement).await;
    }
    let before = db.billing_rows().await;

    let report = db.upgrade().await.unwrap();
    assert_eq!(
        actions(&report),
        expect(
            &[STRIPE_TEST_MODE, BILLING_CATALOG],
            &Action::Applied,
            &Action::Adopted
        )
    );
    assert_eq!(
        db.billing_rows().await,
        before,
        "billing rows are untouched"
    );
    assert_eq!(db.recorded_versions().await, all_versions());
    assert_eq!(db.facts().await, expected_facts().await);
    db.sqlx_accepts_the_records().await;
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn records_for_only_the_first_migrations_are_completed() {
    let db = TestDb::new().await;
    db.run_with_sqlx(migrations_where(|v| v <= 10)).await;
    db.run_by_hand(|v| v > 10 && v < STRIPE_TEST_MODE).await;

    let report = db.upgrade().await.unwrap();
    let mut expected = expect(
        &[11, 12, 14, 15, 16],
        &Action::Adopted,
        &Action::AlreadyRecorded,
    );
    for (version, action) in &mut expected {
        if *version >= STRIPE_TEST_MODE {
            *action = Action::Applied;
        }
    }
    assert_eq!(actions(&report), expected);
    db.sqlx_accepts_the_records().await;
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn the_original_0003_is_completed_and_rerecorded() {
    let db = TestDb::new().await;
    let history: Vec<Migration> = MIGRATOR
        .iter()
        .filter(|m| m.version < STRIPE_TEST_MODE)
        .map(|m| match m.version {
            3 => Migration::new(
                3,
                m.description.clone(),
                MigrationType::Simple,
                Cow::Borrowed(ORIGINAL_0003),
                false,
            ),
            _ => m.clone(),
        })
        .collect();
    db.run_with_sqlx(history).await;
    for statement in BILLING_ROWS {
        db.execute(statement).await;
    }

    let report = db.upgrade().await.unwrap();
    let Action::Repaired { added } = &report.outcomes[2].action else {
        panic!("0003 is repaired: {report}");
    };
    let added: Vec<String> = added.iter().map(ToString::to_string).collect();
    assert_eq!(
        added,
        [
            "column accounts.is_zero_pro boolean not null default false",
            "column accounts.last_monthly_grant_at timestamp with time zone",
        ]
    );
    assert_eq!(report.outcomes[3].action, Action::AlreadyRecorded);
    assert_eq!(db.facts().await, expected_facts().await);
    let balance: i64 = sqlx::query_scalar("SELECT balance_cents FROM accounts")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(balance, 1234);
    db.sqlx_accepts_the_records().await;
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn a_migration_half_applied_by_hand_is_refused_and_nothing_changes() {
    let db = TestDb::new().await;
    db.run_by_hand(|v| v < STRIPE_TEST_MODE).await;
    // One of 0017's two tables, created by hand.
    db.execute(
        "CREATE TABLE stripe_test_customers (
            zero_user_id TEXT PRIMARY KEY CHECK (zero_user_id <> ''),
            stripe_customer_id TEXT NOT NULL CHECK (stripe_customer_id <> ''),
            livemode BOOLEAN NOT NULL DEFAULT false CHECK (NOT livemode),
            updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )",
    )
    .await;
    let before = db.facts().await;

    let error = db.upgrade().await.unwrap_err();
    let UpgradeError::Refused {
        version, refusal, ..
    } = &error
    else {
        panic!("refused: {error}");
    };
    assert_eq!(*version, STRIPE_TEST_MODE);
    assert!(matches!(refusal, Refusal::Partial { .. }), "{error}");
    assert!(
        error
            .to_string()
            .contains("missing: table stripe_test_events"),
        "{error}"
    );
    assert!(!db.has_record_table().await, "the run left nothing behind");
    assert_eq!(db.facts().await, before);
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn a_recorded_migration_whose_tables_are_gone_is_refused() {
    let db = TestDb::new().await;
    db.run_with_sqlx(migrations_where(|v| v <= STRIPE_TEST_MODE))
        .await;
    db.execute("DROP TABLE stripe_test_events; DROP TABLE stripe_test_customers")
        .await;

    let error = db.upgrade().await.unwrap_err();
    assert!(
        matches!(
            error,
            UpgradeError::Refused {
                version: STRIPE_TEST_MODE,
                refusal: Refusal::RecordedButAbsent { .. },
                ..
            }
        ),
        "{error}"
    );
    assert_eq!(
        db.recorded_versions().await,
        migrations_where(|v| v <= STRIPE_TEST_MODE)
            .iter()
            .map(|m| m.version)
            .collect::<Vec<_>>()
    );
    db.finish().await;
}

/// The state the first production release found (run 48925194119): a record
/// for version 1 whose checksum is not 0001's, and none of 0001's tables.
/// The upgrade refuses, changes nothing, and says what the schema holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn a_ledger_from_another_application_is_refused_and_described() {
    let db = TestDb::new().await;
    db.execute(
        "CREATE TABLE _sqlx_migrations (
            version BIGINT PRIMARY KEY,
            description TEXT NOT NULL,
            installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
            success BOOLEAN NOT NULL,
            checksum BYTEA NOT NULL,
            execution_time BIGINT NOT NULL
        );
        INSERT INTO _sqlx_migrations (version, description, installed_on, success, checksum, execution_time)
        VALUES (1, 'init users', '2026-11-02T10:00:00Z', true, '\\x00ff', 2500000);
        CREATE TABLE app_users (id BIGINT PRIMARY KEY, secret_name TEXT);
        INSERT INTO app_users VALUES (1, 'row data');",
    )
    .await;
    let before = db.facts().await;

    let error = db.upgrade().await.unwrap_err();
    assert!(
        matches!(
            error,
            UpgradeError::Refused {
                version: 1,
                refusal: Refusal::StaleUnconfirmed,
                ..
            }
        ),
        "{error}"
    );
    let diagnosis = error.diagnosis().expect("a refusal carries a diagnosis");
    assert_eq!(diagnosis.schema, "public");
    assert_eq!(diagnosis.records.len(), 1);
    assert_eq!(diagnosis.records[0].checksum, ChecksumMatch::NoFile);
    assert!(diagnosis.tables_present.is_empty(), "{diagnosis}");
    assert!(diagnosis.tables_missing.contains(&"accounts".to_owned()));
    assert_eq!(diagnosis.other_tables, 1);
    let text = diagnosis.to_string();
    assert!(
        text.contains(
            "0001 \"init users\", recorded 2026-11-02 10:00Z, its SQL ran; checksum matches no file of this build (this build's 0001 is \"create accounts\")"
        ),
        "{text}"
    );
    assert!(
        !text.contains("app_users") && !text.contains("row data"),
        "{text}"
    );
    assert_eq!(db.facts().await, before, "nothing changed");
    assert_eq!(db.recorded_versions().await, vec![1]);
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn a_failed_record_is_refused() {
    let db = TestDb::new().await;
    db.run_with_sqlx(migrations_where(|v| v < STRIPE_TEST_MODE))
        .await;
    db.execute("UPDATE _sqlx_migrations SET success = false WHERE version = 5")
        .await;
    let error = db.upgrade().await.unwrap_err();
    assert!(
        matches!(error, UpgradeError::RecordedAsFailed { version: 5 }),
        "{error}"
    );
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn a_dry_run_reports_and_changes_nothing() {
    let db = TestDb::new().await;
    db.run_by_hand(|v| v < STRIPE_TEST_MODE).await;
    let before = db.facts().await;

    let report = migrate::upgrade(&mut db.connect().await, true)
        .await
        .unwrap();
    assert!(!report.committed);
    assert_eq!(
        actions(&report),
        expect(
            &[STRIPE_TEST_MODE, BILLING_CATALOG],
            &Action::Applied,
            &Action::Adopted
        )
    );
    assert!(report.to_string().contains("dry run"));
    assert!(!db.has_record_table().await);
    assert_eq!(db.facts().await, before);
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn a_new_migration_on_main_is_applied_and_an_unknown_record_is_tolerated() {
    let db = TestDb::new().await;
    db.upgrade().await.unwrap();

    // A later migration, as the next one added to migrations/ would arrive.
    let mut newer: Vec<Migration> = MIGRATOR.iter().cloned().collect();
    newer.push(Migration::new(
        9_999,
        Cow::Borrowed("later table"),
        MigrationType::Simple,
        Cow::Borrowed("CREATE TABLE later_table (id BIGINT PRIMARY KEY);"),
        false,
    ));
    let report = migrate::upgrade_with(&mut db.connect().await, &newer, false)
        .await
        .unwrap();
    assert_eq!(report.outcomes.last().unwrap().action, Action::Applied);
    assert_eq!(
        report
            .outcomes
            .iter()
            .filter(|o| o.action == Action::Applied)
            .count(),
        1
    );

    // The previous build, run again after a rollback of the code.
    let older = db.upgrade().await.unwrap();
    assert_eq!(older.unknown_records, [9_999]);
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn concurrent_upgrades_apply_each_migration_once() {
    let db = TestDb::new().await;
    let (first, second) = tokio::join!(db.upgrade(), db.upgrade());
    let applied = [first.unwrap(), second.unwrap()]
        .iter()
        .flat_map(|r| r.outcomes.iter())
        .filter(|o| o.action == Action::Applied)
        .count();
    assert_eq!(applied, MIGRATOR.iter().count());
    db.sqlx_accepts_the_records().await;
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn status_reads_records_without_changing_anything() {
    let db = TestDb::new().await;
    let empty = migrate::status(&mut db.connect().await).await.unwrap();
    assert!(empty
        .migrations
        .iter()
        .all(|(_, _, state)| *state == RecordState::Pending));
    assert!(!db.has_record_table().await, "status creates nothing");

    db.run_with_sqlx(migrations_where(|v| v < STRIPE_TEST_MODE))
        .await;
    let partial = migrate::status(&mut db.connect().await).await.unwrap();
    assert!(!partial.is_current());
    assert!(partial.to_string().ends_with(&format!(
        "{} of {} migrations recorded",
        MIGRATOR.iter().count() - 2,
        MIGRATOR.iter().count()
    )));

    db.upgrade().await.unwrap();
    assert!(migrate::status(&mut db.connect().await)
        .await
        .unwrap()
        .is_current());
    db.finish().await;
}

/// Another app's first migration, recorded by sqlx under version 1, as a
/// database that belongs to something else would have it.
fn another_apps_history() -> Vec<Migration> {
    vec![Migration::new(
        1,
        Cow::Borrowed("create users"),
        MigrationType::Simple,
        Cow::Borrowed("CREATE TABLE users (id BIGINT PRIMARY KEY, email TEXT NOT NULL);"),
        false,
    )]
}

/// Every `_sqlx_migrations` row, as text.
async fn record_rows(db: &TestDb) -> Vec<String> {
    sqlx::query_scalar("SELECT t::text FROM _sqlx_migrations t ORDER BY version")
        .fetch_all(&db.pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn inspecting_another_apps_database_after_a_refusal_changes_nothing() {
    let db = TestDb::new().await;
    db.run_with_sqlx(another_apps_history()).await;
    let facts = db.facts().await;
    let records = record_rows(&db).await;

    let mut conn = db.connect().await;
    let error = migrate::upgrade(&mut conn, false).await.unwrap_err();
    assert!(
        matches!(
            error,
            UpgradeError::Refused {
                version: 1,
                refusal: Refusal::StaleUnconfirmed,
                ..
            }
        ),
        "{error}"
    );
    // On the connection the failed upgrade used, as the binary does.
    let inspected = migrate::inspect(&mut conn).await.unwrap();
    assert_eq!(inspected.database, db.name);
    assert_eq!(inspected.schema.as_deref(), Some("public"));
    assert_eq!(inspected.tables, ["_sqlx_migrations", "users"]);
    assert!(inspected
        .schemas
        .iter()
        .any(|s| s.name == "public" && s.tables == 2));
    let Records::Rows(rows) = &inspected.records else {
        panic!("rows: {inspected:?}");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].version, rows[0].description.as_str()),
        (1, "create users")
    );
    let text = inspected.to_string();
    assert!(
        text.contains("0001 create users, success true, checksum "),
        "{text}"
    );
    assert!(
        text.contains("this build expects 0001 create accounts, checksum "),
        "{text}"
    );
    assert!(text.contains("(differs)"), "{text}");
    assert!(
        text.contains(&format!(
            "this build's migrations with no row ({}): 0002, 0003, ",
            MIGRATOR.iter().count() - 1
        )),
        "{text}"
    );

    assert_eq!(db.facts().await, facts, "diagnostics change nothing");
    assert_eq!(record_rows(&db).await, records);
    drop(conn);
    db.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn inspecting_a_database_without_a_record_table_changes_nothing() {
    let db = TestDb::new().await;
    let inspected = migrate::inspect(&mut db.connect().await).await.unwrap();
    assert_eq!(inspected.records, Records::Absent);
    assert_eq!(inspected.tables, Vec::<String>::new());
    assert!(!db.has_record_table().await);
    db.finish().await;
}

/// The test server's URL with the database replaced by `name`.
fn url_for(name: &str) -> String {
    let url = std::env::var("DATABASE_URL").unwrap();
    let (base, query) = url
        .split_once('?')
        .map_or((url.as_str(), None), |(b, q)| (b, Some(q)));
    let (server, _) = base.rsplit_once('/').unwrap();
    match query {
        Some(query) => format!("{server}/{name}?{query}"),
        None => format!("{server}/{name}"),
    }
}

/// The password in a URL, if it has one.
fn url_password(url: &str) -> Option<String> {
    let authority = url.split_once("://")?.1.split(['/', '?']).next()?;
    let (userinfo, _) = authority.rsplit_once('@')?;
    userinfo
        .split_once(':')
        .map(|(_, password)| password.to_owned())
}

fn run_binary(url: &str) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_zpay-migrate"))
        .arg("apply")
        .env("DATABASE_URL", url)
        .env("GITHUB_ACTIONS", "true")
        .output()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable PostgreSQL (DATABASE_URL)"]
async fn the_binary_prints_diagnostics_on_refusal_and_no_secrets() {
    let db = TestDb::new().await;
    db.run_with_sqlx(another_apps_history()).await;
    let url = url_for(&db.name);

    let output = run_binary(&url);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    let lines: Vec<&str> = stderr.lines().collect();
    assert!(
        lines[0].starts_with(
            "zpay-migrate: migration 0001 (create accounts): recorded with a checksum"
        ),
        "{stderr}"
    );
    // The refusal's own description, then the read-only facts.
    let header = lines
        .iter()
        .position(|line| line.starts_with("database this run reached (read-only diagnostics"))
        .expect("the diagnostics header");
    assert_eq!(
        lines[header - 1],
        "nothing was changed (the upgrade runs in one transaction)"
    );
    assert!(lines[header + 1].starts_with("  host "), "{stderr}");
    assert!(
        lines[header + 2].starts_with(&format!("  database {}, user ", db.name)),
        "{stderr}"
    );
    assert!(stderr.contains("  tables in public (2): _sqlx_migrations, users"));
    assert!(stderr.contains("this build expects 0001 create accounts"));
    assert!(!stderr.contains(&url), "the URL is never printed");
    if let Some(password) = url_password(&url).filter(|p| p.len() >= 3) {
        assert!(!stderr.contains(&password), "the password is never printed");
    }
    assert!(lines.iter().all(|line| !line.starts_with("::")));
    assert_eq!(db.facts().await.len(), 4, "users: table, two columns, key");
    db.finish().await;

    // A run that succeeds prints no diagnostics.
    let fresh = TestDb::new().await;
    let output = run_binary(&url_for(&fresh.name));
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("diagnostics"), "{stdout}");
    fresh.finish().await;
}
