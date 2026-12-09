//! Wallet proof of ownership with Sign-In with Ethereum (EIP-4361) messages.
//!
//! Sign-in, sign-up and linking all follow the same protocol:
//!
//! 1. The server issues a nonce for one purpose, wallet type, address and
//!    chain (and, for linking, one identity). It is stored as a
//!    [`WalletNonceRecord`] keyed by the nonce, so every server instance
//!    sharing the database can verify it.
//! 2. The wallet signs an EIP-4361 message carrying that nonce.
//! 3. The server parses the message and accepts it only if [`check_message`]
//!    passes and the signature belongs to the address. Only then is the nonce
//!    consumed (atomically, see `service::wallet_nonce`), so a nonce gives at
//!    most one successful proof.
//!
//! The statement is fixed per purpose so the user always sees what the
//! signature authorises; a sign-in signature cannot link or create.

use crate::errors::{AuthMethodsError, Result};
use crate::siwe::{SiweAccount, SiweMessage};
use crate::types::WalletType;
use crate::wallet::{keccak256, normalize_wallet_address};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Default domain wallets sign in to.
pub const DEFAULT_WALLET_AUTH_DOMAIN: &str = "zauth.zero.tech";
/// Default nonce lifetime in seconds.
pub const DEFAULT_WALLET_NONCE_TTL_SECS: u64 = 300;
/// Longest nonce lifetime accepted in configuration.
pub const MAX_WALLET_NONCE_TTL_SECS: u64 = 3600;
/// Tolerated clock difference for `Issued At` and `Not Before`.
pub const WALLET_CLOCK_SKEW_SECS: i64 = 60;
/// Chain ID of Solana mainnet in Sign-In with Solana messages.
pub const SOLANA_MAINNET_CHAIN_ID: &str = "mainnet";

/// Settings of wallet sign-in messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalletAuthConfig {
    /// Domain (host, optionally `:port`) the message must name
    pub domain: String,
    /// URI put in issued messages; its authority must equal `domain`
    pub uri: String,
    /// EVM chain IDs a message may name; the first is the default
    pub evm_chain_ids: Vec<u64>,
    /// How long an issued nonce stays valid, in seconds
    pub nonce_ttl_secs: u64,
}

impl Default for WalletAuthConfig {
    fn default() -> Self {
        Self {
            domain: DEFAULT_WALLET_AUTH_DOMAIN.to_string(),
            uri: format!("https://{DEFAULT_WALLET_AUTH_DOMAIN}"),
            evm_chain_ids: vec![1],
            nonce_ttl_secs: DEFAULT_WALLET_NONCE_TTL_SECS,
        }
    }
}

impl WalletAuthConfig {
    /// Check that issued messages would pass verification: the URI must be
    /// http(s) on the domain and at least one EVM chain must be allowed.
    pub fn validate(&self) -> Result<()> {
        if uri_authority(&self.uri).as_deref() != Some(self.domain.as_str()) {
            return Err(AuthMethodsError::Other(format!(
                "wallet auth URI '{}' is not on domain '{}'",
                self.uri, self.domain
            )));
        }
        if self.evm_chain_ids.is_empty() {
            return Err(AuthMethodsError::Other(
                "wallet auth needs at least one EVM chain".to_string(),
            ));
        }
        Ok(())
    }
}

/// What a wallet signature is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WalletNoncePurpose {
    /// Sign in to the identity the wallet is linked to
    SignIn,
    /// Create a new identity owned by the wallet
    SignUp,
    /// Link the wallet to the signed-in identity
    Link,
}

impl WalletNoncePurpose {
    /// Statement shown to the user in the signed message.
    pub fn statement(self) -> &'static str {
        match self {
            Self::SignIn => "Sign in to zauth with this wallet.",
            Self::SignUp => "Create a zauth account with this wallet.",
            Self::Link => "Link this wallet to your zauth account.",
        }
    }
}

/// Request for a nonce.
#[derive(Debug, Clone)]
pub struct WalletNonceRequest {
    /// What the signature will be used for
    pub purpose: WalletNoncePurpose,
    /// Wallet type, which selects the signature scheme
    pub wallet_type: WalletType,
    /// Address that will sign
    pub address: String,
    /// Chain ID; the configured default when absent
    pub chain_id: Option<String>,
    /// Identity the wallet will be linked to (linking only)
    pub identity_id: Option<Uuid>,
}

/// Nonce as stored until it is used or expires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletNonceRecord {
    /// What the signature may be used for
    pub purpose: WalletNoncePurpose,
    /// Wallet type the nonce was issued for
    pub wallet_type: WalletType,
    /// Normalized address the nonce was issued for
    pub address: String,
    /// Chain ID the message must name
    pub chain_id: String,
    /// Identity the nonce was issued to (linking only)
    pub identity_id: Option<Uuid>,
    /// Unix seconds when issued
    pub issued_at: u64,
    /// Unix seconds after which the nonce is refused
    pub expires_at: u64,
}

/// An issued nonce with the message to sign.
#[derive(Debug, Clone)]
pub struct WalletNonceChallenge {
    /// The nonce
    pub nonce: String,
    /// Complete EIP-4361 message for the wallet to sign
    pub message: String,
    /// The fields of `message`
    pub fields: SiweMessage,
}

/// A signed message presented as proof of wallet ownership.
#[derive(Debug, Clone)]
pub struct WalletProof {
    /// The exact text the wallet signed
    pub message: String,
    /// The signature (65 bytes for EVM, 64 for Solana)
    pub signature: Vec<u8>,
}

/// A wallet whose ownership was just proven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedWallet {
    /// Wallet type
    pub wallet_type: WalletType,
    /// Normalized address
    pub address: String,
    /// Chain ID named in the message
    pub chain_id: String,
}

/// What the caller expects the proof to be for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpectedProof {
    /// Required purpose
    pub purpose: WalletNoncePurpose,
    /// Required identity (linking only)
    pub identity_id: Option<Uuid>,
}

/// Account kind a wallet type signs with.
pub fn account_for(wallet_type: WalletType) -> SiweAccount {
    match wallet_type {
        WalletType::Solana => SiweAccount::Solana,
        _ => SiweAccount::Ethereum,
    }
}

/// Chain ID for a nonce request: the requested one if allowed, else the default.
pub fn resolve_chain_id(
    config: &WalletAuthConfig,
    wallet_type: WalletType,
    requested: Option<&str>,
) -> Result<String> {
    let chain_id = match (requested, wallet_type) {
        (Some(chain_id), _) => chain_id.trim().to_string(),
        (None, WalletType::Solana) => SOLANA_MAINNET_CHAIN_ID.to_string(),
        (None, _) => config
            .evm_chain_ids
            .first()
            .map(u64::to_string)
            .ok_or_else(|| AuthMethodsError::Other("no EVM chain is configured".to_string()))?,
    };
    ensure_chain_allowed(config, wallet_type, &chain_id)?;
    Ok(chain_id)
}

fn ensure_chain_allowed(
    config: &WalletAuthConfig,
    wallet_type: WalletType,
    chain_id: &str,
) -> Result<()> {
    let allowed = match wallet_type {
        WalletType::Solana => chain_id == SOLANA_MAINNET_CHAIN_ID,
        _ => chain_id
            .parse::<u64>()
            .is_ok_and(|id| config.evm_chain_ids.contains(&id)),
    };
    if !allowed {
        return Err(mismatch(&format!("chain ID '{chain_id}' is not allowed")));
    }
    Ok(())
}

/// The message issued for `record` with `nonce`.
pub fn issue_message(
    config: &WalletAuthConfig,
    record: &WalletNonceRecord,
    nonce: &str,
) -> Result<SiweMessage> {
    Ok(SiweMessage {
        domain: config.domain.clone(),
        account: account_for(record.wallet_type),
        address: display_address(record.wallet_type, &record.address),
        statement: Some(record.purpose.statement().to_string()),
        uri: config.uri.clone(),
        version: "1".to_string(),
        chain_id: record.chain_id.clone(),
        nonce: nonce.to_string(),
        issued_at: to_datetime(record.issued_at)?,
        expiration_time: Some(to_datetime(record.expires_at)?),
        not_before: None,
        request_id: None,
        resources: Vec::new(),
    })
}

/// Check every field of a signed message against the nonce record, the
/// configuration and the clock. The signature is checked separately.
pub fn check_message(
    config: &WalletAuthConfig,
    expected: &ExpectedProof,
    record: &WalletNonceRecord,
    message: &SiweMessage,
    now: u64,
) -> Result<()> {
    check_binding(expected, record)?;
    if now > record.expires_at {
        return Err(AuthMethodsError::WalletNonceExpired);
    }
    check_origin(config, message)?;
    check_subject(config, record, message)?;
    check_timing(message, now)
}

fn check_binding(expected: &ExpectedProof, record: &WalletNonceRecord) -> Result<()> {
    if record.purpose != expected.purpose {
        return Err(mismatch("nonce was issued for another purpose"));
    }
    if record.identity_id != expected.identity_id {
        return Err(mismatch("nonce was issued to another identity"));
    }
    Ok(())
}

fn check_origin(config: &WalletAuthConfig, message: &SiweMessage) -> Result<()> {
    if message.domain != config.domain {
        return Err(mismatch(&format!(
            "domain '{}' is not '{}'",
            message.domain, config.domain
        )));
    }
    if uri_authority(&message.uri).as_deref() != Some(config.domain.as_str()) {
        return Err(mismatch(&format!(
            "URI '{}' is not on '{}'",
            message.uri, config.domain
        )));
    }
    if message.version != "1" {
        return Err(mismatch("version must be 1"));
    }
    Ok(())
}

fn check_subject(
    config: &WalletAuthConfig,
    record: &WalletNonceRecord,
    message: &SiweMessage,
) -> Result<()> {
    if message.account != account_for(record.wallet_type) {
        return Err(mismatch("account kind does not match the wallet type"));
    }
    let address = normalize_wallet_address(record.wallet_type, &message.address)
        .map_err(|_| mismatch("address is not a valid wallet address"))?;
    if address != record.address {
        return Err(mismatch(
            "address differs from the one the nonce was issued for",
        ));
    }
    if message.chain_id != record.chain_id {
        return Err(mismatch(
            "chain ID differs from the one the nonce was issued for",
        ));
    }
    ensure_chain_allowed(config, record.wallet_type, &message.chain_id)?;
    if message.statement.as_deref() != Some(record.purpose.statement()) {
        return Err(mismatch("statement does not match the purpose"));
    }
    Ok(())
}

fn check_timing(message: &SiweMessage, now: u64) -> Result<()> {
    let now = i64::try_from(now).map_err(|_| mismatch("clock out of range"))?;
    if message.issued_at.timestamp() > now + WALLET_CLOCK_SKEW_SECS {
        return Err(mismatch("issued in the future"));
    }
    if let Some(not_before) = message.not_before {
        if not_before.timestamp() > now + WALLET_CLOCK_SKEW_SECS {
            return Err(mismatch("not valid yet"));
        }
    }
    match message.expiration_time {
        Some(expiration) if expiration.timestamp() <= now => {
            Err(AuthMethodsError::WalletNonceExpired)
        }
        _ => Ok(()),
    }
}

/// `host[:port]` of an http(s) URI.
fn uri_authority(uri: &str) -> Option<String> {
    let parsed = url::Url::parse(uri).ok()?;
    if !matches!(parsed.scheme(), "https" | "http") {
        return None;
    }
    let host = parsed.host_str()?;
    Some(match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

/// Address as wallets expect to see it: EIP-55 checksummed for EVM.
pub fn display_address(wallet_type: WalletType, address: &str) -> String {
    match wallet_type {
        WalletType::Solana => address.to_string(),
        _ => eip55_checksum(address),
    }
}

/// EIP-55 mixed-case checksum of an EVM address (`0x` + 40 hex digits).
pub fn eip55_checksum(address: &str) -> String {
    let lower = address.trim_start_matches("0x").to_ascii_lowercase();
    let hash = keccak256(lower.as_bytes());
    let mut checksummed = String::with_capacity(42);
    checksummed.push_str("0x");
    for (index, c) in lower.chars().enumerate() {
        let byte = hash.get(index / 2).copied().unwrap_or(0);
        let nibble = if index % 2 == 0 {
            byte >> 4
        } else {
            byte & 0x0f
        };
        if c.is_ascii_alphabetic() && nibble >= 8 {
            checksummed.push(c.to_ascii_uppercase());
        } else {
            checksummed.push(c);
        }
    }
    checksummed
}

fn to_datetime(unix_secs: u64) -> Result<DateTime<Utc>> {
    i64::try_from(unix_secs)
        .ok()
        .and_then(|secs| DateTime::from_timestamp(secs, 0))
        .ok_or_else(|| AuthMethodsError::Other(format!("timestamp {unix_secs} out of range")))
}

fn mismatch(reason: &str) -> AuthMethodsError {
    AuthMethodsError::WalletMessageInvalid(reason.to_string())
}

#[cfg(test)]
#[path = "wallet_auth_tests.rs"]
mod tests;
