//! Pseudonyms for personal data in logs.
//!
//! Logs never carry email addresses or client IP addresses in clear text.
//! They carry a keyed hash instead: one value always gives the same
//! pseudonym, so an operator can still follow an address or a client across
//! log lines, but without the server key nobody can test guesses against the
//! logs. (An unkeyed hash of an email is reversed by hashing candidate
//! addresses.)
//!
//! The key comes from the service master key under its own HKDF context, so
//! it is the same on every instance and after restarts, and it is never used
//! for anything but log pseudonyms.

use zeroize::Zeroizing;
use zid_crypto::{blake3_keyed_hash, hkdf_derive_32, CryptoError};

/// HKDF context of the log pseudonym key.
const LOG_PSEUDONYM_CONTEXT: &[u8] = b"cypher:zid-server:log-pseudonym:v1";

/// Bytes of the keyed hash kept in a pseudonym (64 bits: enough to tell
/// values apart in logs, too short to be a useful oracle).
const PSEUDONYM_BYTES: usize = 8;

/// Turns personal data into stable, keyed pseudonyms for log fields.
#[derive(Clone)]
pub(crate) struct LogPseudonyms {
    key: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for LogPseudonyms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LogPseudonyms(..)")
    }
}

impl LogPseudonyms {
    /// Pseudonyms keyed from the service master key.
    pub fn from_master_key(master_key: &[u8; 32]) -> Result<Self, CryptoError> {
        let key = hkdf_derive_32(master_key, LOG_PSEUDONYM_CONTEXT)?;
        Ok(Self {
            key: Zeroizing::new(key),
        })
    }

    /// Pseudonym of an email address. Case and surrounding spaces are
    /// ignored, as they are when the address is stored.
    pub fn email(&self, email: &str) -> String {
        self.pseudonym("email", &email.trim().to_lowercase())
    }

    /// Pseudonym of a client IP address.
    pub fn ip(&self, ip_address: &str) -> String {
        self.pseudonym("ip", ip_address)
    }

    /// `kind` separates the domains, so an email and an IP never share one.
    fn pseudonym(&self, kind: &str, value: &str) -> String {
        let input = [kind.as_bytes(), b":", value.as_bytes()].concat();
        let hash = blake3_keyed_hash(&self.key, &input);
        hex::encode(&hash[..PSEUDONYM_BYTES])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pseudonyms(master_key: u8) -> LogPseudonyms {
        LogPseudonyms::from_master_key(&[master_key; 32]).expect("32-byte HKDF output")
    }

    #[test]
    fn email_pseudonym_is_stable_and_ignores_case_and_spaces() {
        let logs = pseudonyms(1);
        let pseudonym = logs.email("Someone@Example.com");
        assert_eq!(pseudonym, logs.email("  someone@example.com "));
        assert_eq!(pseudonym.len(), PSEUDONYM_BYTES * 2);
        assert!(!pseudonym.contains("someone"));
    }

    #[test]
    fn pseudonyms_depend_on_the_server_key() {
        let email = "someone@example.com";
        assert_ne!(pseudonyms(1).email(email), pseudonyms(2).email(email));
        let unkeyed = hex::encode(&zid_crypto::blake3_hash(email.as_bytes())[..PSEUDONYM_BYTES]);
        assert_ne!(pseudonyms(1).email(email), unkeyed);
    }

    #[test]
    fn email_and_ip_domains_are_separate() {
        let logs = pseudonyms(1);
        assert_ne!(logs.email("10.0.0.1"), logs.ip("10.0.0.1"));
        assert_eq!(logs.ip("10.0.0.1"), logs.ip("10.0.0.1"));
    }

    #[test]
    fn debug_does_not_print_the_key() {
        assert_eq!(format!("{:?}", pseudonyms(1)), "LogPseudonyms(..)");
    }
}
