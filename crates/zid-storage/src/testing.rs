//! Postgres for tests, without any hosted database account.
//!
//! The server is taken from `ZID_TEST_DATABASE_URL` when set (CI services,
//! a local Postgres). Otherwise a local Docker container named
//! `zid-test-postgres` is started on a random loopback port, or reused if it
//! is already running; `docker rm -f zid-test-postgres` discards it.
//! Every call to [`fresh_database_url`] creates a new empty database, so tests
//! are isolated from each other and can run in parallel.

use crate::backend::postgres::PostgresConfig;
use crate::cipher::StorageCipher;
use crate::encrypted::EncryptedStorage;
use crate::errors::{Result, StorageError};
use sqlx::{Connection, PgConnection};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Environment variable naming an existing Postgres server for tests.
pub const TEST_DATABASE_URL_ENV: &str = "ZID_TEST_DATABASE_URL";
const CONTAINER: &str = "zid-test-postgres";
const IMAGE: &str = "postgres:17-alpine";
const READY_TIMEOUT: Duration = Duration::from_secs(90);
/// Master key of [`test_cipher`]; tests only.
pub const TEST_MASTER_KEY: [u8; 32] = [0x5a; 32];

static SERVER_URL: OnceLock<std::result::Result<String, String>> = OnceLock::new();
/// Set once this process has dropped the stale databases of earlier runs.
static STALE_DATABASES_DROPPED: AtomicBool = AtomicBool::new(false);

/// Prefix of every database made by [`fresh_database_url`].
const DATABASE_PREFIX: &str = "zid_test_";
/// Test databases older than this belong to finished runs and are dropped.
/// No test runs this long, and in-use databases refuse the drop anyway.
const STALE_DATABASE_AGE_SECS: f64 = 3600.0;
/// Test databases created before `now() - $1` seconds. `PG_VERSION` is
/// written once when a database is created, so its time is the creation time.
const SQL_STALE_DATABASES: &str = "SELECT datname::text FROM pg_database \
     WHERE datname LIKE 'zid\\_test\\_%' \
     AND (pg_stat_file('base/' || oid || '/PG_VERSION')).modification \
         < now() - make_interval(secs => $1)";

/// URL of a new, empty database on the test server.
pub async fn fresh_database_url() -> Result<String> {
    let server = tokio::task::spawn_blocking(|| SERVER_URL.get_or_init(server_url).clone())
        .await
        .map_err(|e| StorageError::Config(format!("test database setup: {e}")))?
        .map_err(StorageError::Config)?;
    let name = format!("{DATABASE_PREFIX}{}", uuid::Uuid::new_v4().simple());
    let mut admin = connect_with_retry(&server).await?;
    if !STALE_DATABASES_DROPPED.swap(true, Ordering::SeqCst) {
        drop_stale_databases(&mut admin).await;
    }
    sqlx::query(&format!("CREATE DATABASE \"{name}\""))
        .execute(&mut admin)
        .await
        .map_err(|e| StorageError::Database(format!("create test database: {e}")))?;
    // Closing is best effort; the database is already created.
    let _ = admin.close().await;
    Ok(with_database(&server, &name))
}

/// Drop the test databases that earlier runs left behind.
///
/// Nothing drops a test database when its test ends, and each one is a copy
/// of `template1` (about 8 MB), so a server reused across runs (the shared
/// `zid-test-postgres` container) would grow by every run until its disk is
/// full; Postgres then fails queries or crashes, and whichever test is
/// running fails. Best effort, so it never fails a test: a database still in
/// use refuses `DROP DATABASE` and is left for a later run, and a role that
/// may not read file times (`pg_stat_file`) drops nothing.
async fn drop_stale_databases(admin: &mut PgConnection) {
    let Ok(names) = sqlx::query_scalar::<_, String>(SQL_STALE_DATABASES)
        .bind(STALE_DATABASE_AGE_SECS)
        .fetch_all(&mut *admin)
        .await
    else {
        return;
    };
    for name in names.iter().filter(|name| is_test_database_name(name)) {
        // In use by a running test, or dropped by another process meanwhile.
        let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS \"{name}\""))
            .execute(&mut *admin)
            .await;
    }
}

/// Whether `name` is one [`fresh_database_url`] makes; also keeps the name
/// safe to quote into `DROP DATABASE`.
fn is_test_database_name(name: &str) -> bool {
    name.strip_prefix(DATABASE_PREFIX)
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Pool settings for a test database (short timeouts, migrations on).
pub fn test_config(url: &str) -> PostgresConfig {
    let mut config = PostgresConfig::new(url);
    config.acquire_timeout = Duration::from_secs(30);
    config
}

/// The fixed cipher used by test storages.
pub fn test_cipher() -> StorageCipher {
    // TEST_MASTER_KEY is 32 bytes and derivation of 32-byte keys cannot fail.
    StorageCipher::from_master_key(&TEST_MASTER_KEY).expect("test cipher")
}

/// Encrypted storage over a new, migrated test database.
pub async fn postgres_test_storage() -> Result<EncryptedStorage> {
    let url = fresh_database_url().await?;
    EncryptedStorage::postgres(&test_config(&url), test_cipher()).await
}

async fn connect_with_retry(url: &str) -> Result<PgConnection> {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        match PgConnection::connect(url).await {
            Ok(conn) => return Ok(conn),
            Err(e) if Instant::now() >= deadline => {
                return Err(StorageError::Database(format!(
                    "connect to test server: {e}"
                )))
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
}

/// Replace the database name in a Postgres URL.
fn with_database(url: &str, database: &str) -> String {
    let (base, query) = match url.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (url, None),
    };
    let authority_start = base.find("://").map_or(0, |i| i + 3);
    let base = match base[authority_start..].find('/') {
        Some(slash) => &base[..authority_start + slash],
        None => base,
    };
    match query {
        Some(query) => format!("{base}/{database}?{query}"),
        None => format!("{base}/{database}"),
    }
}

fn server_url() -> std::result::Result<String, String> {
    if let Ok(url) = std::env::var(TEST_DATABASE_URL_ENV) {
        return Ok(url);
    }
    let port = match container_port() {
        Some(port) => port,
        None => start_container()?,
    };
    wait_until_ready()?;
    Ok(format!(
        "postgres://postgres:postgres@127.0.0.1:{port}/postgres"
    ))
}

fn docker(args: &[&str]) -> std::result::Result<String, String> {
    let output = Command::new("docker").args(args).output().map_err(|e| {
        format!("Postgres tests need Docker or {TEST_DATABASE_URL_ENV}; docker failed: {e}")
    })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// Host port of the running test container, if it is running.
fn container_port() -> Option<u16> {
    let mapping = docker(&["port", CONTAINER, "5432/tcp"]).ok()?;
    mapping
        .lines()
        .find_map(|line| line.rsplit(':').next()?.trim().parse().ok())
}

fn start_container() -> std::result::Result<u16, String> {
    let run = docker(&[
        "run",
        "-d",
        "--rm",
        "--name",
        CONTAINER,
        "-e",
        "POSTGRES_PASSWORD=postgres",
        "-p",
        "127.0.0.1::5432",
        IMAGE,
        "-c",
        "fsync=off",
        "-c",
        "synchronous_commit=off",
        "-c",
        "max_connections=1000",
    ]);
    // Another test process may have won the race to create it.
    if let Err(e) = run {
        if !e.contains("already in use") {
            return Err(format!("could not start {CONTAINER}: {e}"));
        }
    }
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if let Some(port) = container_port() {
            return Ok(port);
        }
        if Instant::now() >= deadline {
            return Err(format!("{CONTAINER} has no published port"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Wait for the real server: the image's init server does not listen on TCP.
fn wait_until_ready() -> std::result::Result<(), String> {
    let deadline = Instant::now() + READY_TIMEOUT;
    let probe = [
        "exec",
        CONTAINER,
        "pg_isready",
        "-h",
        "127.0.0.1",
        "-U",
        "postgres",
        "-q",
    ];
    while docker(&probe).is_err() {
        if Instant::now() >= deadline {
            return Err(format!("{CONTAINER} did not become ready"));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{is_test_database_name, with_database};

    #[test]
    fn only_names_of_fresh_databases_are_dropped() {
        let cases = [
            ("zid_test_0f1e2d3c4b5a69788796a5b4c3d2e1f0", true),
            ("zid_test_", false),
            ("zid_test_x\"; DROP TABLE y; --", false),
            ("postgres", false),
            ("zid_prod_0f1e2d3c", false),
        ];
        for (name, expected) in cases {
            assert_eq!(is_test_database_name(name), expected, "{name}");
        }
    }

    #[test]
    fn with_database_replaces_only_the_path() {
        let cases = [
            ("postgres://u:p@h:5/postgres", "postgres://u:p@h:5/db"),
            (
                "postgres://u:p@h:5/x?sslmode=disable",
                "postgres://u:p@h:5/db?sslmode=disable",
            ),
            ("postgres://u:p@h:5", "postgres://u:p@h:5/db"),
        ];
        for (url, expected) in cases {
            assert_eq!(with_database(url, "db"), expected);
        }
    }
}
