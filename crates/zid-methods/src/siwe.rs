//! Sign-In with Ethereum (EIP-4361) messages.
//!
//! Solana wallets sign the same format with "Solana account" in the header
//! (Sign-In with Solana). Parsing is strict: fields must appear in the order
//! EIP-4361 defines, nothing may follow them, and timestamps are RFC 3339.
//! The parser only reads the message; [`crate::wallet_auth`] decides whether
//! its fields are acceptable.

use crate::errors::{AuthMethodsError, Result};
use chrono::{DateTime, SecondsFormat, Utc};

const HEADER_INFIX: &str = " wants you to sign in with your ";
const MIN_NONCE_LEN: usize = 8;

/// Kind of account named in the message header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiweAccount {
    /// "Ethereum account" (any EVM chain)
    Ethereum,
    /// "Solana account"
    Solana,
}

impl SiweAccount {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ethereum => "Ethereum",
            Self::Solana => "Solana",
        }
    }

    fn from_header(kind: &str) -> Result<Self> {
        match kind {
            "Ethereum account:" => Ok(Self::Ethereum),
            "Solana account:" => Ok(Self::Solana),
            _ => Err(invalid("unknown account kind in header")),
        }
    }
}

/// A parsed or to-be-signed EIP-4361 message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiweMessage {
    /// Host (and port) of the site asking for the signature
    pub domain: String,
    /// Account kind in the header
    pub account: SiweAccount,
    /// Signing address as written in the message
    pub address: String,
    /// Human-readable statement, without line breaks
    pub statement: Option<String>,
    /// URI of the resource the user signs in to
    pub uri: String,
    /// Message version, always "1"
    pub version: String,
    /// Chain ID (decimal for EVM, e.g. "mainnet" for Solana)
    pub chain_id: String,
    /// Server-issued nonce, alphanumeric
    pub nonce: String,
    /// When the message was created
    pub issued_at: DateTime<Utc>,
    /// After this the message must not be accepted
    pub expiration_time: Option<DateTime<Utc>>,
    /// Before this the message must not be accepted
    pub not_before: Option<DateTime<Utc>>,
    /// Opaque request identifier
    pub request_id: Option<String>,
    /// Resources the user agrees to
    pub resources: Vec<String>,
}

impl SiweMessage {
    /// Render the message exactly as the wallet signs it.
    pub fn to_message_string(&self) -> String {
        let mut text = format!(
            "{}{HEADER_INFIX}{} account:\n{}\n\n",
            self.domain,
            self.account.as_str(),
            self.address
        );
        if let Some(statement) = &self.statement {
            text.push_str(statement);
            text.push('\n');
        }
        text.push_str(&format!(
            "\nURI: {}\nVersion: {}\nChain ID: {}\nNonce: {}\nIssued At: {}",
            self.uri,
            self.version,
            self.chain_id,
            self.nonce,
            format_time(&self.issued_at)
        ));
        self.push_optional_fields(&mut text);
        text
    }

    fn push_optional_fields(&self, text: &mut String) {
        if let Some(expiration) = &self.expiration_time {
            text.push_str(&format!("\nExpiration Time: {}", format_time(expiration)));
        }
        if let Some(not_before) = &self.not_before {
            text.push_str(&format!("\nNot Before: {}", format_time(not_before)));
        }
        if let Some(request_id) = &self.request_id {
            text.push_str(&format!("\nRequest ID: {request_id}"));
        }
        if !self.resources.is_empty() {
            text.push_str("\nResources:");
            for resource in &self.resources {
                text.push_str(&format!("\n- {resource}"));
            }
        }
    }

    /// Parse a message in EIP-4361 format.
    pub fn parse(text: &str) -> Result<Self> {
        if text.contains('\r') {
            return Err(invalid("carriage returns are not allowed"));
        }
        let mut lines = Lines::new(text);
        let (domain, account) = parse_header(lines.next_line()?)?;
        let address = non_empty(lines.next_line()?, "address")?.to_string();
        lines.expect_blank()?;
        let statement = parse_statement(&mut lines)?;
        let uri = lines.field("URI")?.to_string();
        let version = lines.field("Version")?.to_string();
        let chain_id = non_empty(lines.field("Chain ID")?, "chain ID")?.to_string();
        let nonce = parse_nonce(lines.field("Nonce")?)?;
        let issued_at = parse_time(lines.field("Issued At")?)?;
        let expiration_time = lines.optional_field("Expiration Time").map(parse_time);
        let not_before = lines.optional_field("Not Before").map(parse_time);
        let request_id = lines.optional_field("Request ID").map(str::to_string);
        let resources = lines.resources()?;
        lines.expect_end()?;
        Ok(Self {
            domain,
            account,
            address,
            statement,
            uri,
            version,
            chain_id,
            nonce,
            issued_at,
            expiration_time: expiration_time.transpose()?,
            not_before: not_before.transpose()?,
            request_id,
            resources,
        })
    }
}

/// Format a timestamp the way messages carry it (RFC 3339, UTC, seconds).
pub fn format_time(time: &DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn parse_time(raw: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|time| time.with_timezone(&Utc))
        .map_err(|_| invalid(&format!("invalid RFC 3339 timestamp '{raw}'")))
}

fn parse_header(line: &str) -> Result<(String, SiweAccount)> {
    let (domain, kind) = line
        .split_once(HEADER_INFIX)
        .ok_or_else(|| invalid("missing sign-in header"))?;
    let domain = non_empty(domain, "domain")?;
    Ok((domain.to_string(), SiweAccount::from_header(kind)?))
}

/// The statement is optional: either a blank line follows the address
/// block directly, or one statement line and then a blank line.
fn parse_statement(lines: &mut Lines<'_>) -> Result<Option<String>> {
    if lines.peek() == Some("") {
        lines.next_line()?;
        return Ok(None);
    }
    let statement = lines.next_line()?.to_string();
    lines.expect_blank()?;
    Ok(Some(statement))
}

fn parse_nonce(raw: &str) -> Result<String> {
    if raw.len() < MIN_NONCE_LEN || !raw.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(invalid("nonce must be at least 8 alphanumeric characters"));
    }
    Ok(raw.to_string())
}

fn non_empty<'a>(value: &'a str, what: &str) -> Result<&'a str> {
    if value.trim().is_empty() || value.trim() != value {
        return Err(invalid(&format!("{what} is empty or padded")));
    }
    Ok(value)
}

fn invalid(reason: &str) -> AuthMethodsError {
    AuthMethodsError::WalletMessageInvalid(reason.to_string())
}

/// Cursor over the message lines.
struct Lines<'a> {
    lines: Vec<&'a str>,
    position: usize,
}

impl<'a> Lines<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            lines: text.split('\n').collect(),
            position: 0,
        }
    }

    fn peek(&self) -> Option<&'a str> {
        self.lines.get(self.position).copied()
    }

    fn next_line(&mut self) -> Result<&'a str> {
        let line = self.peek().ok_or_else(|| invalid("message is truncated"))?;
        self.position += 1;
        Ok(line)
    }

    fn expect_blank(&mut self) -> Result<()> {
        match self.next_line()? {
            "" => Ok(()),
            _ => Err(invalid("expected a blank line")),
        }
    }

    fn field(&mut self, name: &str) -> Result<&'a str> {
        self.optional_field(name)
            .ok_or_else(|| invalid(&format!("missing '{name}' field")))
    }

    fn optional_field(&mut self, name: &str) -> Option<&'a str> {
        let value = self.peek()?.strip_prefix(name)?.strip_prefix(": ")?;
        self.position += 1;
        Some(value)
    }

    fn resources(&mut self) -> Result<Vec<String>> {
        if self.peek() != Some("Resources:") {
            return Ok(Vec::new());
        }
        self.position += 1;
        let mut resources = Vec::new();
        while let Some(resource) = self.peek().and_then(|line| line.strip_prefix("- ")) {
            resources.push(non_empty(resource, "resource")?.to_string());
            self.position += 1;
        }
        Ok(resources)
    }

    fn expect_end(&self) -> Result<()> {
        match self.peek() {
            None => Ok(()),
            Some(line) => Err(invalid(&format!("unexpected line '{line}'"))),
        }
    }
}

#[cfg(test)]
#[path = "siwe_tests.rs"]
mod tests;
