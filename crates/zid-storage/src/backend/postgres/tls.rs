//! TLS mode decision for Postgres connections.
//!
//! Invariant: a connection is made without `sslmode=verify-full` only when
//! its host is loopback (or a Unix socket), or when it is the one host an
//! operator named in a [`PlaintextHost`]. Every other host is forced to
//! `verify-full` (certificate chain checked against the bundled webpki roots,
//! host name checked), whatever the URL asks for.
//!
//! Why the exemption exists and why it is shaped this way: the local proof
//! (`scripts/prove-local.sh`, docker mode) runs the server image in its own
//! container, which reaches a throwaway Postgres without TLS by container
//! name, not by loopback. Rather than trust any non-loopback name silently,
//! the operator must name that exact host (`DATABASE_ALLOW_PLAINTEXT_HOST`
//! in zid-server). It cannot reach a hosted database by accident:
//! - it names one host and is compared exactly with the URL's host; a URL
//!   with another host is refused, not quietly verified or downgraded;
//! - the name must be a single DNS label starting with a letter (no dots, no
//!   IP address), the shape of a container or compose service name, so it can
//!   never match a public host such as Neon's `ep-….neon.tech`;
//! - zid-server refuses the variable on Vercel and logs a warning when set.

use crate::errors::{Result, StorageError};
use sqlx::postgres::PgSslMode;
use std::net::IpAddr;

/// Longest DNS label (RFC 1035).
const MAX_LABEL_LEN: usize = 63;

/// A private, single-label host allowed to use the URL's own `sslmode`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaintextHost(String);

impl PlaintextHost {
    /// Validate `name`: one DNS label of ASCII letters, digits, `-` or `_`,
    /// starting with a letter. The leading letter also rules out numeric
    /// forms such as `167772165` or `0x7f000001` that resolvers read as IPv4.
    pub fn new(name: &str) -> Result<Self> {
        let name = name.trim();
        let is_label = name.len() <= MAX_LABEL_LEN
            && name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !is_label {
            return Err(StorageError::Config(format!(
                "plaintext Postgres host {name:?} must be a single-label name such as a \
                 container name (letters, digits, '-' or '_', starting with a letter)"
            )));
        }
        Ok(Self(name.to_ascii_lowercase()))
    }

    /// The validated host name, lower case.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn matches(&self, host: &str) -> bool {
        host.eq_ignore_ascii_case(&self.0)
    }
}

/// The TLS mode for a connection to `host` whose URL asked for `requested`.
///
/// Errors when an exemption is configured for another host: the operator
/// named a plaintext host, so a URL elsewhere means a mixed-up setup.
pub(crate) fn ssl_mode_for(
    host: &str,
    requested: PgSslMode,
    exemption: Option<&PlaintextHost>,
) -> Result<PgSslMode> {
    match exemption {
        Some(exempt) if exempt.matches(host) => Ok(requested),
        Some(_) => Err(StorageError::Config(
            "the plaintext Postgres host does not match the host of the database URL".into(),
        )),
        None if is_local_host(host) => Ok(requested),
        None => Ok(PgSslMode::VerifyFull),
    }
}

fn is_local_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost")
        || bare.starts_with('/')
        || bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(host: &str, exemption: Option<&str>) -> Result<PgSslMode> {
        let exemption = exemption.map(|name| PlaintextHost::new(name).unwrap());
        ssl_mode_for(host, PgSslMode::Disable, exemption.as_ref())
    }

    #[test]
    fn without_exemption_only_loopback_keeps_the_requested_mode() {
        let cases = [
            ("ep-cool-1.us-east-2.aws.neon.tech", false),
            ("db.example.com", false),
            ("10.0.0.5", false),
            ("zauth-proof-1-pg", false),
            ("localhost", true),
            ("127.0.0.1", true),
            ("[::1]", true),
            ("/var/run/postgresql", true),
        ];
        for (host, keeps) in cases {
            let expected = if keeps {
                PgSslMode::Disable
            } else {
                PgSslMode::VerifyFull
            };
            assert_eq!(
                format!("{:?}", mode(host, None).unwrap()),
                format!("{expected:?}"),
                "{host}"
            );
        }
    }

    #[test]
    fn exemption_keeps_the_requested_mode_for_its_exact_host() {
        let mode = mode("Zauth-Proof-1-PG", Some("zauth-proof-1-pg")).unwrap();
        assert!(matches!(mode, PgSslMode::Disable));
    }

    #[test]
    fn exemption_for_another_host_is_an_error() {
        for host in ["ep-cool-1.us-east-2.aws.neon.tech", "localhost", "other-pg"] {
            assert!(mode(host, Some("zauth-proof-1-pg")).is_err(), "{host}");
        }
    }

    #[test]
    fn exemption_must_be_a_single_label_name() {
        let rejected = [
            "",
            " ",
            "ep-cool-1.us-east-2.aws.neon.tech",
            "neon.tech",
            "10.0.0.5",
            "167772165",
            "0x7f000001",
            "::1",
            "[::1]",
            "/tmp",
            "host name",
            &"a".repeat(MAX_LABEL_LEN + 1),
        ];
        for name in rejected {
            assert!(PlaintextHost::new(name).is_err(), "{name:?}");
        }
        for name in ["postgres", "zauth-proof-42-pg", "db_1"] {
            assert_eq!(PlaintextHost::new(name).unwrap().as_str(), name);
        }
    }
}
