//! `zpay-migrate`: bring the database named by `DATABASE_URL` up to this
//! build's migrations, or show where it stands.
//!
//! ```text
//! zpay-migrate apply            upgrade, then print what each migration has
//! zpay-migrate apply --dry-run  the same work, rolled back
//! zpay-migrate status           read _sqlx_migrations only (read-only transaction)
//! ```
//!
//! The URL is never printed. Under GitHub Actions its host, user and password
//! are masked before anything else is written, in case a server error quotes
//! one of them.
//!
//! When a run fails it prints, on stderr after the error, read-only facts
//! about the database it reached (`migrate::inspect`): the shortened host
//! and port, database, shortened user, schema, tables and every
//! `_sqlx_migrations` row next to this build's checksums. The exit status is
//! the same with or without them. See docs/production-migrations.md.

use std::process::ExitCode;

use sqlx::postgres::PgConnectOptions;
use sqlx::{ConnectOptions, Connection, PgConnection};
use z_billing_store::migrate::{self, inspect};

const USAGE: &str =
    "usage: zpay-migrate apply [--dry-run] | zpay-migrate status (reads DATABASE_URL)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    Apply { dry_run: bool },
    Status,
}

fn parse(args: &[String]) -> Option<Command> {
    match args {
        [command] if command == "apply" => Some(Command::Apply { dry_run: false }),
        [command, flag] if command == "apply" && flag == "--dry-run" => {
            Some(Command::Apply { dry_run: true })
        }
        [command] if command == "status" => Some(Command::Status),
        _ => None,
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = parse(&args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let url = match std::env::var("DATABASE_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => {
            eprintln!("zpay-migrate: DATABASE_URL is not set; nothing was done");
            return ExitCode::FAILURE;
        }
    };
    if std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true") {
        for secret in url_secrets(&url) {
            println!("::add-mask::{secret}");
        }
    }
    match run(command, &url).await {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("zpay-migrate: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command, url: &str) -> Result<String, String> {
    // The URL parser's errors do not quote the URL; keep it that way.
    let options: PgConnectOptions = url
        .parse()
        .map_err(|error| format!("DATABASE_URL is not a valid PostgreSQL URL ({error})"))?;
    let mut conn = match options.connect().await {
        Ok(conn) => conn,
        Err(error) => {
            return Err(format!(
                "cannot connect to the database: {error}\n{UNREACHED_HEADER}\n{}",
                url_target(&options)
            ))
        }
    };
    let output = match command {
        Command::Apply { dry_run } => migrate::upgrade(&mut conn, dry_run)
            .await
            .map(|report| report.to_string()),
        Command::Status => migrate::status(&mut conn)
            .await
            .map(|status| status.to_string()),
    };
    let output = match output {
        Ok(output) => Ok(output),
        Err(error) => Err(format!(
            "{}\n{}",
            failure_message(&error),
            diagnostics(&mut conn, &options).await
        )),
    };
    // Closing politely is best effort; the result is already decided.
    let _ = conn.close().await;
    output
}

const UNREACHED_HEADER: &str =
    "database DATABASE_URL names (not reached; the password and URL are never printed):";

const DIAGNOSTICS_HEADER: &str =
    "database this run reached (read-only diagnostics; the password and URL are never printed):";

/// Read-only facts about the database `conn` reached, for a failed run.
/// They never change the outcome: if they cannot be read, they say so.
async fn diagnostics(conn: &mut PgConnection, options: &PgConnectOptions) -> String {
    let facts = match migrate::inspect(conn).await {
        Ok(facts) => facts.to_string(),
        Err(error) => format!(
            "  diagnostics unavailable: {}\n",
            inspect::escape(&error.to_string())
        ),
    };
    format!(
        "{DIAGNOSTICS_HEADER}\n  host {}, port {} (from DATABASE_URL, host shortened)\n{}",
        inspect::shorten_host(options.get_host()),
        options.get_port(),
        facts.trim_end()
    )
}

/// What the URL names, for a run that could not connect.
fn url_target(options: &PgConnectOptions) -> String {
    format!(
        "  host {}, port {}, database {}, user {} (host and user shortened)",
        inspect::shorten_host(options.get_host()),
        options.get_port(),
        options
            .get_database()
            .map_or_else(|| "(not set)".to_owned(), inspect::escape),
        inspect::shorten(options.get_username())
    )
}

/// The error, what the database held if the upgrade refused, and the
/// reassurance that nothing changed.
fn failure_message(error: &migrate::UpgradeError) -> String {
    let mut message = error.to_string();
    if let Some(diagnosis) = error.diagnosis() {
        message.push('\n');
        message.push_str(&diagnosis.to_string());
    }
    message.push_str("\nnothing was changed (the upgrade runs in one transaction)");
    message
}

/// The parts of a PostgreSQL URL worth masking: host, user and password,
/// each as written and percent-decoded.
fn url_secrets(url: &str) -> Vec<String> {
    let Some((_, rest)) = url.split_once("://") else {
        return Vec::new();
    };
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    let (userinfo, hosts) = authority.rsplit_once('@').unwrap_or(("", authority));
    let (user, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
    let mut parts = vec![user.to_owned(), password.to_owned()];
    for host in hosts.split(',') {
        let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
        parts.push(name.to_owned());
    }
    let mut secrets: Vec<String> = parts
        .iter()
        .flat_map(|part| [part.clone(), percent_decode(part)])
        .filter(|part| part.len() >= 3)
        .collect();
    secrets.sort();
    secrets.dedup();
    secrets
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        let hex = bytes
            .get(index + 1..index + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        if let (b'%', Some(decoded)) = (byte, hex) {
            out.push(decoded);
            index += 3;
        } else {
            out.push(byte);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands() {
        let cases: [(&[&str], Option<Command>); 5] = [
            (&["apply"], Some(Command::Apply { dry_run: false })),
            (
                &["apply", "--dry-run"],
                Some(Command::Apply { dry_run: true }),
            ),
            (&["status"], Some(Command::Status)),
            (&[], None),
            (&["apply", "--force"], None),
        ];
        for (args, expected) in cases {
            let args: Vec<String> = args.iter().map(ToString::to_string).collect();
            assert_eq!(parse(&args), expected, "{args:?}");
        }
    }

    #[test]
    fn masks_host_user_and_password() {
        let secrets = url_secrets(
            "postgresql://neon_owner:p%40ss%2Fword@ep-cool-1.eu.aws.neon.tech:5432/zpay_production_db?sslmode=require",
        );
        for expected in [
            "neon_owner",
            "p%40ss%2Fword",
            "p@ss/word",
            "ep-cool-1.eu.aws.neon.tech",
        ] {
            assert!(
                secrets.contains(&expected.to_owned()),
                "{expected} in {secrets:?}"
            );
        }
        assert!(!secrets.iter().any(|s| s.contains("zpay_production_db")));
    }

    #[test]
    fn masks_nothing_in_a_url_without_parts() {
        assert_eq!(url_secrets("not a url"), Vec::<String>::new());
    }
}
