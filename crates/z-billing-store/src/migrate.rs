//! Bring a PostgreSQL database up to the migrations in `migrations/`, whatever
//! state it is in, and say what it has afterwards.
//!
//! [`upgrade`] works in one transaction, under the advisory lock sqlx's own
//! migrator takes, so concurrent runs wait for each other and a failed run
//! changes nothing:
//!
//! 1. It builds the reference: inside a savepoint it runs every migration in a
//!    scratch schema, reads the catalog after each one, then rolls the
//!    savepoint back. Nothing of it is kept.
//! 2. For each migration, in order, it compares the reference with the live
//!    schema and `_sqlx_migrations` and decides (see [`plan`]): keep, adopt a
//!    migration whose schema is already there (record only), re-record one
//!    recorded under an earlier checksum, apply one that is absent, repair one
//!    that lacks only columns or indexes, or refuse.
//! 3. It checks that the live schema now contains the whole reference schema.
//!
//! Nothing is ever dropped, and existing rows are only changed by the
//! migrations' own SQL. Records use sqlx's table and checksums, so
//! `sqlx::migrate!().run()` accepts the result.

mod catalog;
pub mod diagnosis;
pub mod inspect;
pub mod plan;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Instant;

use sqlx::migrate::{Migration, Migrator};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use catalog::quote_ident;
pub use catalog::{snapshot, Fact};
use diagnosis::{ChecksumMatch, Diagnosis, RecordSummary};
pub use inspect::inspect;
use plan::{decide, fingerprint, is_ddl_only, level, Decision, Record, Refusal, Step};

/// The migrations of this crate, embedded at build time.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// How long a statement waits for a table lock before the run gives up, so a
/// migration never queues production traffic behind it for long.
const LOCK_TIMEOUT: &str = "15s";

/// The record table, as sqlx's migrator creates it.
const CREATE_RECORD_TABLE: &str = "CREATE TABLE IF NOT EXISTS _sqlx_migrations (
    version BIGINT PRIMARY KEY,
    description TEXT NOT NULL,
    installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
    success BOOLEAN NOT NULL,
    checksum BYTEA NOT NULL,
    execution_time BIGINT NOT NULL
)";

/// `execution_time` of a record written without running the migration.
const NOT_EXECUTED: i64 = -1;

/// What [`upgrade`] did with one migration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Recorded and present before the run.
    AlreadyRecorded,
    /// Its schema was present without a record; the record was written.
    Adopted,
    /// Recorded under an earlier checksum, schema present; the record was updated.
    Rerecorded,
    /// Its SQL ran and the record was written.
    Applied,
    /// Partly present; the missing columns or indexes were added and it was recorded.
    Repaired {
        /// What was added.
        added: Vec<Fact>,
    },
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyRecorded => write!(f, "already recorded"),
            Self::Adopted => write!(f, "adopted (schema was present, record written)"),
            Self::Rerecorded => write!(f, "re-recorded (schema present, checksum updated)"),
            Self::Applied => write!(f, "applied"),
            Self::Repaired { added } => {
                write!(f, "repaired, added: ")?;
                write_list(f, added)
            }
        }
    }
}

/// One migration and what happened to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Migration version.
    pub version: i64,
    /// Migration description, as sqlx reads it from the file name.
    pub description: String,
    /// What the run did.
    pub action: Action,
}

/// The result of an [`upgrade`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The schema that was upgraded.
    pub schema: String,
    /// Every migration, in order.
    pub outcomes: Vec<Outcome>,
    /// Recorded versions this build does not know (from a newer release).
    pub unknown_records: Vec<i64>,
    /// False for a dry run: the transaction was rolled back.
    pub committed: bool,
}

impl Report {
    /// How many migrations got the given kind of action.
    fn count(&self, matches: fn(&Action) -> bool) -> usize {
        self.outcomes.iter().filter(|o| matches(&o.action)).count()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for outcome in &self.outcomes {
            writeln!(
                f,
                "{:04} {}: {}",
                outcome.version, outcome.description, outcome.action
            )?;
        }
        for version in &self.unknown_records {
            writeln!(
                f,
                "{version:04}: recorded in the database, unknown to this build (left alone)"
            )?;
        }
        let latest = self.outcomes.last().map_or_else(
            || "none".to_owned(),
            |o| format!("{:04} {}", o.version, o.description),
        );
        write!(
            f,
            "schema {}: {} of {} migrations recorded, latest {latest}; this run applied {}, adopted {}, re-recorded {}, repaired {}",
            self.schema,
            self.outcomes.len(),
            self.outcomes.len(),
            self.count(|a| *a == Action::Applied),
            self.count(|a| *a == Action::Adopted),
            self.count(|a| *a == Action::Rerecorded),
            self.count(|a| matches!(a, Action::Repaired { .. })),
        )?;
        if !self.committed {
            write!(f, " (dry run: rolled back, nothing changed)")?;
        }
        Ok(())
    }
}

/// Why an upgrade stopped. Nothing was changed.
#[derive(Debug, thiserror::Error)]
pub enum UpgradeError {
    /// A query failed.
    #[error("{context}: {source}")]
    Database {
        /// What was being done.
        context: String,
        /// The database error.
        #[source]
        source: sqlx::Error,
    },
    /// The connection has no current schema (its `search_path` names none that exists).
    #[error("the connection has no current schema; check the role's search_path")]
    NoSchema,
    /// `_sqlx_migrations` holds a failed record.
    #[error("migration {version:04} is recorded as failed (success = false) in _sqlx_migrations; inspect the database before upgrading")]
    RecordedAsFailed {
        /// The version.
        version: i64,
    },
    /// A migration opts out of transactions, which the one-transaction upgrade cannot run.
    #[error("migration {version:04} ({description}) is marked no-transaction; the upgrade runs everything in one transaction")]
    NoTransaction {
        /// The version.
        version: i64,
        /// Its description.
        description: String,
    },
    /// A migration fails even on an empty scratch schema.
    #[error("migration {version:04} ({description}) fails on an empty schema: {source}")]
    Broken {
        /// The version.
        version: i64,
        /// Its description.
        description: String,
        /// The database error.
        #[source]
        source: sqlx::Error,
    },
    /// A migration failed on the live schema.
    #[error("migration {version:04} ({description}) failed: {source}")]
    Apply {
        /// The version.
        version: i64,
        /// Its description.
        description: String,
        /// The database error.
        #[source]
        source: sqlx::Error,
    },
    /// The database's state for a migration cannot be explained safely.
    #[error("migration {version:04} ({description}): {}", describe_refusal(.refusal))]
    Refused {
        /// The version.
        version: i64,
        /// Its description.
        description: String,
        /// Why.
        refusal: Refusal,
        /// What the database held, for the log.
        diagnosis: Box<Diagnosis>,
    },
    /// The upgraded schema still lacks part of the reference schema.
    #[error("after the upgrade the schema still lacks: {}", list(.missing))]
    Unverified {
        /// What is missing.
        missing: Vec<Fact>,
    },
}

impl UpgradeError {
    /// What the database held when the upgrade refused, if it refused.
    #[must_use]
    pub fn diagnosis(&self) -> Option<&Diagnosis> {
        match self {
            Self::Refused { diagnosis, .. } => Some(diagnosis),
            _ => None,
        }
    }
}

fn describe_refusal(refusal: &Refusal) -> String {
    match refusal {
        Refusal::RecordedButAbsent { missing } => format!(
            "recorded as applied, but none of its schema is present; missing: {}",
            list(missing)
        ),
        Refusal::StaleUnconfirmed => "recorded with a checksum that is not this build's file (an earlier version of it, or a migration of another application), and its schema cannot confirm this version ran".to_owned(),
        Refusal::Partial { present, missing } => format!(
            "partly applied by hand and cannot be completed safely; present: {}; missing: {}",
            list(present),
            list(missing)
        ),
    }
}

fn list(facts: &[Fact]) -> String {
    facts
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

fn write_list(f: &mut fmt::Formatter<'_>, facts: &[Fact]) -> fmt::Result {
    write!(f, "{}", list(facts))
}

fn database(context: impl Into<String>) -> impl FnOnce(sqlx::Error) -> UpgradeError {
    let context = context.into();
    move |source| UpgradeError::Database { context, source }
}

/// Upgrade the connection's current schema to every migration of [`MIGRATOR`].
///
/// With `dry_run` the same work is done and then rolled back.
///
/// # Errors
///
/// Returns an [`UpgradeError`] when a query or migration fails or the
/// database's state cannot be explained safely; nothing is changed then.
pub async fn upgrade(conn: &mut PgConnection, dry_run: bool) -> Result<Report, UpgradeError> {
    upgrade_with(conn, MIGRATOR.migrations.as_ref(), dry_run).await
}

/// [`upgrade`] with an explicit list of migrations, sorted by version.
///
/// # Errors
///
/// As [`upgrade`].
pub async fn upgrade_with(
    conn: &mut PgConnection,
    migrations: &[Migration],
    dry_run: bool,
) -> Result<Report, UpgradeError> {
    let mut tx = conn
        .begin()
        .await
        .map_err(database("begin the upgrade transaction"))?;
    let schema = prepare(&mut tx).await?;
    let records = read_records(&mut tx).await?;
    if let Some((&version, _)) = records.iter().find(|(_, r)| !r.success) {
        return Err(UpgradeError::RecordedAsFailed { version });
    }
    if let Some(m) = migrations.iter().find(|m| m.no_tx) {
        return Err(UpgradeError::NoTransaction {
            version: m.version,
            description: m.description.to_string(),
        });
    }

    let reference = build_reference(&mut tx, migrations, &schema).await?;
    let mut live = read_live(&mut tx, &schema).await?;
    let mut outcomes = Vec::with_capacity(migrations.len());
    for (index, migration) in migrations.iter().enumerate() {
        let print = fingerprint(&reference, index + 1);
        let record = records.get(&migration.version).map(|r| {
            if r.checksum == migration.checksum.as_ref() {
                Record::Matching
            } else {
                Record::Stale
            }
        });
        let decision = decide(Step {
            position: index + 1,
            level: level(&reference, &live),
            record,
            fingerprint: &print,
            live: &live,
            ddl_only: is_ddl_only(&migration.sql),
        })
        .map_err(|refusal| UpgradeError::Refused {
            version: migration.version,
            description: migration.description.to_string(),
            refusal,
            diagnosis: Box::new(Diagnosis::new(
                &schema,
                summarize(&records, migrations),
                reference.last().unwrap_or(&BTreeSet::new()),
                &live,
            )),
        })?;
        let action = carry_out(&mut tx, migration, decision, record).await?;
        if matches!(action, Action::Applied | Action::Repaired { .. }) {
            live = read_live(&mut tx, &schema).await?;
        }
        outcomes.push(Outcome {
            version: migration.version,
            description: migration.description.to_string(),
            action,
        });
    }

    if let Some(expected) = reference.last() {
        let missing: Vec<Fact> = expected.difference(&live).cloned().collect();
        if !missing.is_empty() {
            return Err(UpgradeError::Unverified { missing });
        }
    }
    let unknown_records = records
        .keys()
        .copied()
        .filter(|v| !migrations.iter().any(|m| m.version == *v))
        .collect();
    if dry_run {
        tx.rollback()
            .await
            .map_err(database("roll back the dry run"))?;
    } else {
        tx.commit().await.map_err(database("commit the upgrade"))?;
    }
    Ok(Report {
        schema,
        outcomes,
        unknown_records,
        committed: !dry_run,
    })
}

/// Set the transaction up: lock timeout, search path, advisory lock and record table.
/// Returns the schema being upgraded.
async fn prepare(tx: &mut Transaction<'_, Postgres>) -> Result<String, UpgradeError> {
    execute(
        tx,
        &format!("SET LOCAL lock_timeout = '{LOCK_TIMEOUT}'"),
        "set the lock timeout",
    )
    .await?;
    let schema: Option<String> = sqlx::query_scalar("SELECT current_schema()::text")
        .fetch_one(&mut **tx)
        .await
        .map_err(database("read the current schema"))?;
    let schema = schema.ok_or(UpgradeError::NoSchema)?;
    set_search_path(tx, &schema).await?;
    let name: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(&mut **tx)
        .await
        .map_err(database("read the database name"))?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_id(&name))
        .execute(&mut **tx)
        .await
        .map_err(database(
            "take the migration lock (another upgrade may be running)",
        ))?;
    execute(tx, CREATE_RECORD_TABLE, "create _sqlx_migrations").await?;
    Ok(schema)
}

async fn execute(
    tx: &mut Transaction<'_, Postgres>,
    sql: &str,
    context: &str,
) -> Result<(), UpgradeError> {
    sqlx::raw_sql(sql)
        .execute(&mut **tx)
        .await
        .map(drop)
        .map_err(database(context))
}

async fn set_search_path(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
) -> Result<(), UpgradeError> {
    execute(
        tx,
        &format!("SET LOCAL search_path TO {}", quote_ident(schema)),
        "set the search path",
    )
    .await
}

/// One row of `_sqlx_migrations`.
struct StoredRecord {
    checksum: Vec<u8>,
    success: bool,
    description: String,
    installed_on: String,
    execution_time: i64,
}

async fn read_records(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<BTreeMap<i64, StoredRecord>, UpgradeError> {
    let rows: Vec<(i64, Vec<u8>, bool, String, String, i64)> = sqlx::query_as(
        "SELECT version, checksum, success, description, \
                to_char(installed_on AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI\"Z\"'), \
                execution_time \
         FROM _sqlx_migrations ORDER BY version",
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(database("read _sqlx_migrations"))?;
    Ok(rows
        .into_iter()
        .map(
            |(version, checksum, success, description, installed_on, execution_time)| {
                (
                    version,
                    StoredRecord {
                        checksum,
                        success,
                        description,
                        installed_on,
                        execution_time,
                    },
                )
            },
        )
        .collect())
}

/// The records as the diagnosis prints them: no checksum bytes, only which
/// file of this build each checksum equals.
fn summarize(
    records: &BTreeMap<i64, StoredRecord>,
    migrations: &[Migration],
) -> Vec<RecordSummary> {
    records
        .iter()
        .map(|(&version, record)| {
            let own = migrations.iter().find(|m| m.version == version);
            let checksum = if own.is_some_and(|m| m.checksum.as_ref() == record.checksum) {
                ChecksumMatch::SameVersion
            } else if let Some(other) = migrations
                .iter()
                .find(|m| m.checksum.as_ref() == record.checksum)
            {
                ChecksumMatch::OtherVersion(other.version)
            } else {
                ChecksumMatch::NoFile
            };
            RecordSummary {
                version,
                description: record.description.clone(),
                installed_on: record.installed_on.clone(),
                success: record.success,
                execution_time: record.execution_time,
                checksum,
                expected_description: own.map(|m| m.description.to_string()),
            }
        })
        .collect()
}

async fn read_live(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
) -> Result<BTreeSet<Fact>, UpgradeError> {
    snapshot(tx, schema)
        .await
        .map_err(database(format!("read the catalog of schema {schema}")))
}

/// The schema after each migration, `[0]` being empty, built in a scratch
/// schema inside a savepoint that is rolled back.
async fn build_reference(
    tx: &mut Transaction<'_, Postgres>,
    migrations: &[Migration],
    schema: &str,
) -> Result<Vec<BTreeSet<Fact>>, UpgradeError> {
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut **tx)
        .await
        .map_err(database("read the backend pid"))?;
    let scratch = format!("zpay_migrate_reference_{pid}");
    execute(
        tx,
        "SAVEPOINT zpay_migrate_reference",
        "open the reference savepoint",
    )
    .await?;
    execute(
        tx,
        &format!("CREATE SCHEMA {}", quote_ident(&scratch)),
        "create the scratch schema for the reference (needs CREATE on the database)",
    )
    .await?;
    set_search_path(tx, &scratch).await?;
    let mut reference = vec![BTreeSet::new()];
    for migration in migrations {
        sqlx::raw_sql(&migration.sql)
            .execute(&mut **tx)
            .await
            .map_err(|source| UpgradeError::Broken {
                version: migration.version,
                description: migration.description.to_string(),
                source,
            })?;
        reference.push(
            snapshot(tx, &scratch)
                .await
                .map_err(database("read the reference catalog"))?,
        );
    }
    execute(
        tx,
        "ROLLBACK TO SAVEPOINT zpay_migrate_reference",
        "discard the reference schema",
    )
    .await?;
    execute(
        tx,
        "RELEASE SAVEPOINT zpay_migrate_reference",
        "release the reference savepoint",
    )
    .await?;
    set_search_path(tx, schema).await?;
    Ok(reference)
}

async fn carry_out(
    tx: &mut Transaction<'_, Postgres>,
    migration: &Migration,
    decision: Decision,
    record: Option<Record>,
) -> Result<Action, UpgradeError> {
    match decision {
        Decision::Keep => Ok(Action::AlreadyRecorded),
        Decision::Adopt => {
            insert_record(tx, migration, NOT_EXECUTED).await?;
            Ok(Action::Adopted)
        }
        Decision::Rerecord => {
            update_record(tx, migration).await?;
            Ok(Action::Rerecorded)
        }
        Decision::Apply => {
            let started = Instant::now();
            sqlx::raw_sql(&migration.sql)
                .execute(&mut **tx)
                .await
                .map_err(|source| UpgradeError::Apply {
                    version: migration.version,
                    description: migration.description.to_string(),
                    source,
                })?;
            let nanos = i64::try_from(started.elapsed().as_nanos()).unwrap_or(i64::MAX);
            insert_record(tx, migration, nanos).await?;
            Ok(Action::Applied)
        }
        Decision::Repair { missing } => {
            for fact in &missing {
                if let Some(sql) = addition(fact) {
                    sqlx::raw_sql(&sql)
                        .execute(&mut **tx)
                        .await
                        .map_err(|source| UpgradeError::Apply {
                            version: migration.version,
                            description: format!("{} (adding {fact})", migration.description),
                            source,
                        })?;
                }
            }
            if record.is_some() {
                update_record(tx, migration).await?;
            } else {
                insert_record(tx, migration, NOT_EXECUTED).await?;
            }
            Ok(Action::Repaired { added: missing })
        }
    }
}

/// SQL that adds a missing column or index on its own, as the reference has it.
fn addition(fact: &Fact) -> Option<String> {
    match fact {
        Fact::Column {
            table,
            column,
            data_type,
            not_null,
            default,
            ..
        } => {
            let mut sql = format!(
                "ALTER TABLE {} ADD COLUMN {} {data_type}",
                quote_ident(table),
                quote_ident(column)
            );
            if let Some(default) = default {
                sql.push_str(" DEFAULT ");
                sql.push_str(default);
            }
            if *not_null {
                sql.push_str(" NOT NULL");
            }
            Some(sql)
        }
        Fact::Index { definition, .. } => Some(definition.clone()),
        _ => None,
    }
}

async fn insert_record(
    tx: &mut Transaction<'_, Postgres>,
    migration: &Migration,
    execution_time: i64,
) -> Result<(), UpgradeError> {
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES ($1, $2, TRUE, $3, $4)",
    )
    .bind(migration.version)
    .bind(migration.description.as_ref())
    .bind(migration.checksum.as_ref())
    .bind(execution_time)
    .execute(&mut **tx)
    .await
    .map(drop)
    .map_err(database(format!(
        "record migration {:04}",
        migration.version
    )))
}

async fn update_record(
    tx: &mut Transaction<'_, Postgres>,
    migration: &Migration,
) -> Result<(), UpgradeError> {
    sqlx::query("UPDATE _sqlx_migrations SET checksum = $2, description = $3 WHERE version = $1")
        .bind(migration.version)
        .bind(migration.checksum.as_ref())
        .bind(migration.description.as_ref())
        .execute(&mut **tx)
        .await
        .map(drop)
        .map_err(database(format!(
            "update the record of migration {:04}",
            migration.version
        )))
}

/// Where one migration stands, by its record alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordState {
    /// Recorded with the checksum of this build's file.
    Recorded,
    /// Recorded with another checksum.
    Stale,
    /// Recorded as failed.
    Failed,
    /// Not recorded.
    Pending,
}

impl fmt::Display for RecordState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Recorded => "recorded",
            Self::Stale => "recorded with another checksum",
            Self::Failed => "recorded as failed",
            Self::Pending => "pending",
        })
    }
}

/// The records of a database next to this build's migrations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Every migration of this build with its state.
    pub migrations: Vec<(i64, String, RecordState)>,
    /// Recorded versions this build does not know.
    pub unknown_records: Vec<i64>,
}

impl Status {
    /// Whether every migration is recorded with its current checksum.
    #[must_use]
    pub fn is_current(&self) -> bool {
        self.migrations
            .iter()
            .all(|(_, _, state)| *state == RecordState::Recorded)
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (version, description, state) in &self.migrations {
            writeln!(f, "{version:04} {description}: {state}")?;
        }
        for version in &self.unknown_records {
            writeln!(f, "{version:04}: recorded, unknown to this build")?;
        }
        let recorded = self
            .migrations
            .iter()
            .filter(|(_, _, s)| *s == RecordState::Recorded)
            .count();
        write!(
            f,
            "{recorded} of {} migrations recorded",
            self.migrations.len()
        )
    }
}

/// Read `_sqlx_migrations` in a read-only transaction and compare it with
/// this build's migrations. Changes nothing.
///
/// # Errors
///
/// Returns an error when a query fails.
pub async fn status(conn: &mut PgConnection) -> Result<Status, UpgradeError> {
    let mut tx = conn
        .begin()
        .await
        .map_err(database("begin the status transaction"))?;
    execute(
        &mut tx,
        "SET TRANSACTION READ ONLY",
        "make the transaction read-only",
    )
    .await?;
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
        .fetch_one(&mut *tx)
        .await
        .map_err(database("look for _sqlx_migrations"))?;
    let records = if exists {
        read_records(&mut tx).await?
    } else {
        BTreeMap::new()
    };
    tx.rollback()
        .await
        .map_err(database("end the status transaction"))?;
    let migrations = MIGRATOR
        .migrations
        .iter()
        .map(|m| {
            let state = match records.get(&m.version) {
                None => RecordState::Pending,
                Some(r) if !r.success => RecordState::Failed,
                Some(r) if r.checksum == m.checksum.as_ref() => RecordState::Recorded,
                Some(_) => RecordState::Stale,
            };
            (m.version, m.description.to_string(), state)
        })
        .collect();
    let unknown_records = records
        .keys()
        .copied()
        .filter(|v| !MIGRATOR.migrations.iter().any(|m| m.version == *v))
        .collect();
    Ok(Status {
        migrations,
        unknown_records,
    })
}

/// The advisory lock key sqlx's migrator uses for a database, so an upgrade
/// and an `sqlx migrate run` never overlap.
fn lock_id(database: &str) -> i64 {
    0x3d32_ad9e * i64::from(crc32(database.as_bytes()))
}

/// CRC-32 (IEEE 802.3), the checksum sqlx derives its lock key from.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_the_ieee_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn lock_id_matches_sqlx() {
        // 0x3d32ad9e * crc32("postgres") as sqlx 0.8 computes it.
        assert_eq!(
            lock_id("postgres"),
            0x3d32_ad9e * i64::from(crc32(b"postgres"))
        );
        assert!(lock_id("zpay_production_db") > 0);
    }

    #[test]
    fn the_embedded_migrations_are_sorted_and_transactional() {
        let versions: Vec<i64> = MIGRATOR.migrations.iter().map(|m| m.version).collect();
        let mut sorted = versions.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(versions, sorted);
        assert!(MIGRATOR.migrations.iter().all(|m| !m.no_tx));
    }

    #[test]
    fn additions_rebuild_columns_and_indexes() {
        let column = Fact::Column {
            table: "accounts".into(),
            column: "is_zero_pro".into(),
            data_type: "boolean".into(),
            not_null: true,
            default: Some("false".into()),
            identity: String::new(),
        };
        assert_eq!(
            addition(&column).unwrap(),
            "ALTER TABLE \"accounts\" ADD COLUMN \"is_zero_pro\" boolean DEFAULT false NOT NULL"
        );
        let index = Fact::Index {
            table: "t".into(),
            name: "i".into(),
            definition: "CREATE INDEX i ON t USING btree (a)".into(),
        };
        assert_eq!(
            addition(&index).unwrap(),
            "CREATE INDEX i ON t USING btree (a)"
        );
        assert_eq!(addition(&Fact::Table { table: "t".into() }), None);
    }
}
