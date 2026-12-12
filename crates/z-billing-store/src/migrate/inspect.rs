//! Read-only facts about the database a failed run reached, so a deploy log
//! shows which database `DATABASE_URL` named and what it holds.
//!
//! [`inspect`] reads in its own `READ ONLY` transaction and rolls it back.
//! It reports the database, user and server version; the current schema and
//! `search_path`; the schemas and their tables; and every `_sqlx_migrations`
//! row next to what this build expects for that version.
//!
//! The password and the URL are never read. The user is shortened
//! ([`shorten`]), because under GitHub Actions the full value is masked and
//! would print only as `***`. Text from the database is escaped so it cannot
//! start a new log line.

use std::fmt::{self, Write as _};

use sqlx::migrate::Migration;
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use super::catalog::quote_ident;
use super::{database, execute, UpgradeError, MIGRATOR};

/// Table names shown for the current schema; the rest are counted.
const TABLES_SHOWN: usize = 40;
/// Schemas shown; the rest are counted.
const SCHEMAS_SHOWN: usize = 20;
/// `_sqlx_migrations` rows shown; the rest are counted.
const RECORDS_SHOWN: usize = 500;
/// Bytes of a checksum shown, as hex.
const CHECKSUM_BYTES_SHOWN: usize = 6;
/// How long one diagnostic query may run.
const STATEMENT_TIMEOUT: &str = "10s";

/// A schema and how many tables it has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaTables {
    /// Schema name.
    pub name: String,
    /// Ordinary and partitioned tables in it.
    pub tables: i64,
}

/// One row of `_sqlx_migrations` as the database has it.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RecordRow {
    /// Migration version.
    pub version: i64,
    /// Description stored with it.
    pub description: String,
    /// Whether it is recorded as successful.
    pub success: bool,
    /// Stored checksum.
    pub checksum: Vec<u8>,
}

/// What `_sqlx_migrations` in the current schema holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Records {
    /// There is no current schema, so no table to read.
    NoSchema,
    /// The current schema has no `_sqlx_migrations`.
    Absent,
    /// The table's rows, by version.
    Rows(Vec<RecordRow>),
    /// The table exists but could not be read.
    Unreadable(String),
}

/// A migration of this build, as it would be recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expected {
    /// Migration version.
    pub version: i64,
    /// Description, from the file name.
    pub description: String,
    /// Checksum of the file.
    pub checksum: Vec<u8>,
}

impl From<&Migration> for Expected {
    fn from(migration: &Migration) -> Self {
        Self {
            version: migration.version,
            description: migration.description.to_string(),
            checksum: migration.checksum.to_vec(),
        }
    }
}

/// Facts about the database a connection reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseFacts {
    /// `current_database()`.
    pub database: String,
    /// `current_user`, in full; [`Display`](fmt::Display) shortens it.
    pub user: String,
    /// `server_version`.
    pub server_version: String,
    /// `current_schema()`, if the search path names an existing schema.
    pub schema: Option<String>,
    /// `search_path`.
    pub search_path: String,
    /// Every non-system schema, by name.
    pub schemas: Vec<SchemaTables>,
    /// Tables of the current schema, by name.
    pub tables: Vec<String>,
    /// `_sqlx_migrations` of the current schema.
    pub records: Records,
    /// This build's migrations, by version.
    pub expected: Vec<Expected>,
}

/// Read what [`DatabaseFacts`] holds, in a read-only transaction that is
/// rolled back. Changes nothing.
///
/// # Errors
///
/// Returns an error when the transaction cannot start or an identity or
/// catalog query fails. A `_sqlx_migrations` that cannot be read is reported
/// as [`Records::Unreadable`] instead.
pub async fn inspect(conn: &mut PgConnection) -> Result<DatabaseFacts, UpgradeError> {
    let mut tx = conn
        .begin()
        .await
        .map_err(database("begin the diagnostics transaction"))?;
    execute(
        &mut tx,
        "SET TRANSACTION READ ONLY",
        "make the diagnostics read-only",
    )
    .await?;
    execute(
        &mut tx,
        &format!("SET LOCAL statement_timeout = '{STATEMENT_TIMEOUT}'"),
        "set the diagnostics statement timeout",
    )
    .await?;
    let (database_name, user, server_version, schema, search_path): (
        String,
        String,
        String,
        Option<String>,
        String,
    ) = sqlx::query_as(
        "SELECT current_database()::text, current_user::text, current_setting('server_version'), \
         current_schema()::text, current_setting('search_path')",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(database("read the database identity"))?;
    let schemas = read_schemas(&mut tx).await?;
    let (tables, records) = match &schema {
        Some(schema) => (
            read_tables(&mut tx, schema).await?,
            read_records(&mut tx, schema).await,
        ),
        None => (Vec::new(), Records::NoSchema),
    };
    // Rolling back ends even a transaction a failed read aborted.
    tx.rollback()
        .await
        .map_err(database("end the diagnostics transaction"))?;
    Ok(DatabaseFacts {
        database: database_name,
        user,
        server_version,
        schema,
        search_path,
        schemas,
        tables,
        records,
        expected: MIGRATOR.iter().map(Expected::from).collect(),
    })
}

async fn read_schemas(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<Vec<SchemaTables>, UpgradeError> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT n.nspname::text, count(c.oid) \
         FROM pg_namespace n \
         LEFT JOIN pg_class c ON c.relnamespace = n.oid AND c.relkind IN ('r', 'p') \
         WHERE n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\\_%' \
         GROUP BY n.nspname ORDER BY n.nspname",
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(database("list the schemas"))?;
    Ok(rows
        .into_iter()
        .map(|(name, tables)| SchemaTables { name, tables })
        .collect())
}

async fn read_tables(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
) -> Result<Vec<String>, UpgradeError> {
    sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_class c \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = $1 AND c.relkind IN ('r', 'p') ORDER BY c.relname",
    )
    .bind(schema)
    .fetch_all(&mut **tx)
    .await
    .map_err(database(format!("list the tables of schema {schema}")))
}

/// The last read of the transaction: a failure here aborts it, so it is
/// reported as [`Records::Unreadable`] rather than losing the other facts.
async fn read_records(tx: &mut Transaction<'_, Postgres>, schema: &str) -> Records {
    let table = format!("{}._sqlx_migrations", quote_ident(schema));
    let exists: Result<bool, sqlx::Error> =
        sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(&table)
            .fetch_one(&mut **tx)
            .await;
    match exists {
        Ok(true) => {}
        Ok(false) => return Records::Absent,
        Err(error) => return Records::Unreadable(error.to_string()),
    }
    let rows: Result<Vec<RecordRow>, sqlx::Error> = sqlx::query_as(&format!(
        "SELECT version, description, success, checksum FROM {table} ORDER BY version"
    ))
    .fetch_all(&mut **tx)
    .await;
    match rows {
        Ok(rows) => Records::Rows(rows),
        Err(error) => Records::Unreadable(error.to_string()),
    }
}

/// Enough of `text` to recognize it, never all of it: about a third of its
/// characters at each end, at most 3 at the start and 4 at the end. The
/// result never contains the whole value, so a log mask of it leaves the
/// result readable.
#[must_use]
pub fn shorten(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return "(empty)".to_owned();
    }
    let part = chars.len() / 3;
    let head: String = chars.iter().take(part.min(3)).collect();
    let tail: String = chars.iter().skip(chars.len() - part.min(4)).collect();
    format!("{head}…{tail}")
}

/// A host with its first label shortened ([`shorten`]) and the domain kept,
/// such as `ep-…3d4f.eu-central-1.aws.neon.tech`. A Neon `-pooler` suffix is
/// kept too, so the endpoint id stays recognizable.
#[must_use]
pub fn shorten_host(host: &str) -> String {
    let (label, domain) = host
        .split_once('.')
        .map_or((host, None), |(l, d)| (l, Some(d)));
    let label = match label.strip_suffix("-pooler") {
        Some(endpoint) => format!("{}-pooler", shorten(endpoint)),
        None => shorten(label),
    };
    match domain {
        Some(domain) => format!("{label}.{}", escape(domain)),
        None => label,
    }
}

/// `text` with control characters escaped, so text from the database can
/// never end a log line or start a workflow command.
#[must_use]
pub fn escape(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

fn hex_prefix(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "(empty)".to_owned();
    }
    bytes
        .iter()
        .take(CHECKSUM_BYTES_SHOWN)
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// `items` joined with `, `, the first `shown` of them, then `and N more`.
fn joined(items: &[String], shown: usize) -> String {
    let mut text = items
        .iter()
        .take(shown)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > shown {
        let _ = write!(text, ", and {} more", items.len() - shown);
    }
    text
}

impl DatabaseFacts {
    fn write_records(&self, f: &mut fmt::Formatter<'_>, schema: &str) -> fmt::Result {
        let rows = match &self.records {
            Records::NoSchema => return Ok(()),
            Records::Absent => return writeln!(f, "  _sqlx_migrations: none in {schema}"),
            Records::Unreadable(error) => {
                return writeln!(
                    f,
                    "  _sqlx_migrations in {schema}: cannot be read: {}",
                    escape(error)
                )
            }
            Records::Rows(rows) => rows,
        };
        writeln!(f, "  _sqlx_migrations in {schema}: {} rows", rows.len())?;
        for row in rows.iter().take(RECORDS_SHOWN) {
            write!(
                f,
                "    {:04} {}, success {}, checksum {}; ",
                row.version,
                escape(&row.description),
                row.success,
                hex_prefix(&row.checksum)
            )?;
            match self.expected.iter().find(|e| e.version == row.version) {
                Some(expected) => writeln!(
                    f,
                    "this build expects {:04} {}, checksum {} ({})",
                    expected.version,
                    expected.description,
                    hex_prefix(&expected.checksum),
                    if expected.checksum == row.checksum {
                        "matches"
                    } else {
                        "differs"
                    }
                )?,
                None => writeln!(f, "unknown to this build")?,
            }
        }
        if rows.len() > RECORDS_SHOWN {
            writeln!(f, "    and {} more rows", rows.len() - RECORDS_SHOWN)?;
        }
        let unrecorded: Vec<String> = self
            .expected
            .iter()
            .filter(|e| !rows.iter().any(|r| r.version == e.version))
            .map(|e| format!("{:04}", e.version))
            .collect();
        if !unrecorded.is_empty() {
            writeln!(
                f,
                "  this build's migrations with no row ({}): {}",
                unrecorded.len(),
                joined(&unrecorded, usize::MAX)
            )?;
        }
        Ok(())
    }
}

impl fmt::Display for DatabaseFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "  database {}, user {}, server version {}",
            escape(&self.database),
            shorten(&self.user),
            escape(&self.server_version)
        )?;
        let schema = self.schema.as_deref().map(escape);
        writeln!(
            f,
            "  current schema {}, search_path {}",
            schema
                .as_deref()
                .unwrap_or("none (search_path names no existing schema)"),
            escape(&self.search_path)
        )?;
        let schemas: Vec<String> = self
            .schemas
            .iter()
            .map(|s| format!("{} ({} tables)", escape(&s.name), s.tables))
            .collect();
        writeln!(f, "  schemas: {}", joined(&schemas, SCHEMAS_SHOWN))?;
        if let Some(schema) = &schema {
            let tables: Vec<String> = self.tables.iter().map(|t| escape(t)).collect();
            writeln!(
                f,
                "  tables in {schema} ({}): {}",
                tables.len(),
                joined(&tables, TABLES_SHOWN)
            )?;
            self.write_records(f, schema)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortens_to_recognizable_parts_never_the_whole() {
        let cases = [
            ("", "(empty)"),
            ("ab", "…"),
            ("abc", "a…c"),
            ("postgres", "po…es"),
            ("neondb_owner", "neo…wner"),
            ("zpay_production_db_owner", "zpa…wner"),
            ("ep-cool-darkness-a1b2c3d4", "ep-…c3d4"),
        ];
        for (text, expected) in cases {
            let short = shorten(text);
            assert_eq!(short, expected, "{text}");
            assert!(text.len() < 3 || !short.contains(text), "{text}");
        }
    }

    #[test]
    fn shortens_the_first_label_of_a_host() {
        let cases = [
            (
                "ep-cool-darkness-a1b2c3d4.eu-central-1.aws.neon.tech",
                "ep-…c3d4.eu-central-1.aws.neon.tech",
            ),
            (
                "ep-cool-darkness-a1b2c3d4-pooler.eu-central-1.aws.neon.tech",
                "ep-…c3d4-pooler.eu-central-1.aws.neon.tech",
            ),
            ("localhost", "loc…ost"),
        ];
        for (host, expected) in cases {
            assert_eq!(shorten_host(host), expected, "{host}");
        }
    }

    #[test]
    fn escapes_control_characters_only() {
        assert_eq!(escape("\"$user\", public"), "\"$user\", public");
        assert_eq!(
            escape("x\n::add-mask::y\r"),
            "x\\n::add-mask::y\\r",
            "a newline cannot start a workflow command"
        );
    }

    fn diagnosis(records: Records) -> DatabaseFacts {
        DatabaseFacts {
            database: "zpay_production_db".into(),
            user: "zpay_production_db_owner".into(),
            server_version: "16.4".into(),
            schema: Some("public".into()),
            search_path: "\"$user\", public".into(),
            schemas: vec![SchemaTables {
                name: "public".into(),
                tables: 2,
            }],
            tables: vec!["_sqlx_migrations".into(), "users".into()],
            records,
            expected: vec![
                Expected {
                    version: 1,
                    description: "create accounts".into(),
                    checksum: vec![0xaa; 48],
                },
                Expected {
                    version: 2,
                    description: "create processed webhooks".into(),
                    checksum: vec![0xbb; 48],
                },
            ],
        }
    }

    #[test]
    fn prints_records_next_to_this_builds_checksums() {
        let text = diagnosis(Records::Rows(vec![
            RecordRow {
                version: 1,
                description: "create users".into(),
                success: true,
                checksum: vec![0x12; 48],
            },
            RecordRow {
                version: 20_240_101,
                description: "add\nsessions".into(),
                success: false,
                checksum: vec![0x34; 48],
            },
        ]))
        .to_string();
        let expected = [
            "  database zpay_production_db, user zpa…wner, server version 16.4",
            "  current schema public, search_path \"$user\", public",
            "  schemas: public (2 tables)",
            "  tables in public (2): _sqlx_migrations, users",
            "  _sqlx_migrations in public: 2 rows",
            "    0001 create users, success true, checksum 121212121212; this build expects 0001 create accounts, checksum aaaaaaaaaaaa (differs)",
            "    20240101 add\\nsessions, success false, checksum 343434343434; unknown to this build",
            "  this build's migrations with no row (1): 0002",
        ];
        assert_eq!(text.lines().collect::<Vec<_>>(), expected);
        assert!(!text.contains("zpay_production_db_owner"));
    }

    #[test]
    fn says_when_there_is_no_record_table_or_schema() {
        let absent = diagnosis(Records::Absent).to_string();
        assert!(
            absent.ends_with("  _sqlx_migrations: none in public\n"),
            "{absent}"
        );

        let mut no_schema = diagnosis(Records::NoSchema);
        no_schema.schema = None;
        no_schema.tables.clear();
        let text = no_schema.to_string();
        assert!(text.contains("current schema none (search_path names no existing schema)"));
        assert!(!text.contains("tables in"), "{text}");
    }

    #[test]
    fn long_lists_are_cut_and_counted() {
        let tables: Vec<String> = (0..45).map(|i| format!("t{i:02}")).collect();
        let line = joined(&tables, TABLES_SHOWN);
        assert!(line.starts_with("t00, t01"));
        assert!(line.ends_with("t39, and 5 more"), "{line}");
    }
}
