//! aura-gateway's own zauth sign-in, used to call z-billing (zpay).
//!
//! z-billing lets a service in only with a zauth access token for the
//! `z-billing` audience whose subject is the service's own zauth identity.
//! aura-gateway proves who it is to zauth with its machine key:
//!
//! 1. `GET {ZAUTH_URL}/v1/auth/challenge?machine_id=<uuid>` returns a
//!    challenge (base64 of a zid `Challenge` as JSON).
//! 2. aura-gateway signs the challenge's canonical 130-byte form with its
//!    zid machine key (ML-DSA-87) under the signing context
//!    `(Machine, "zauth-machine-challenge")`.
//! 3. `POST {ZAUTH_URL}/v1/auth/login/machine` with the hex signature
//!    returns an access token (and a refresh token for the session).
//!
//! [`BillingAuth`] keeps one token in memory, renews it about 60 seconds
//! before it expires (refresh first, a new challenge login if refresh
//! fails) and never hands out a token with 30 seconds or less left. Tokens
//! and keys are never logged.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use serde::Deserialize;
use uuid::Uuid;

/// Audience z-billing requires in the token's `aud`.
pub const DEFAULT_AUDIENCE: &str = "z-billing";
/// zauth's challenge endpoint.
pub const DEFAULT_CHALLENGE_PATH: &str = "/v1/auth/challenge";
/// zauth's machine-key login endpoint.
pub const DEFAULT_LOGIN_PATH: &str = "/v1/auth/login/machine";
/// zauth's session refresh endpoint.
pub const DEFAULT_REFRESH_PATH: &str = "/v1/auth/refresh";

/// Renew a cached token once it has this many seconds or less left.
pub const RENEW_BEFORE_EXPIRY_SECS: i64 = 60;
/// Never send a token with this many seconds or less left.
pub const MIN_REMAINING_SECS: i64 = 30;

/// Purpose string of the signing context zauth verifies login challenges
/// under (zauth `zid-crypto` `SignaturePurpose::MachineChallenge`).
const MACHINE_CHALLENGE_PURPOSE: &str = "zauth-machine-challenge";
const ZAUTH_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_LOGGED_BODY: usize = 300;

/// A failed zauth sign-in, refresh or signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZauthError(pub String);

impl fmt::Display for ZauthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ZauthError {}

fn err(message: impl Into<String>) -> ZauthError {
    ZauthError(message.into())
}

/// Where and as whom aura-gateway signs in to zauth.
#[derive(Debug, Clone)]
pub struct ZauthConfig {
    /// zauth base URL, such as `https://zauth.zero.tech` (`ZAUTH_URL`).
    pub base_url: String,
    /// The enrolled machine whose key signs the challenge (`ZAUTH_MACHINE_ID`).
    pub machine_id: Uuid,
    /// Audience the token must carry (`ZAUTH_AUDIENCE`, default `z-billing`).
    /// It is also sent as `audience` in the login request.
    pub audience: String,
    /// `ZAUTH_CHALLENGE_PATH`, default [`DEFAULT_CHALLENGE_PATH`].
    pub challenge_path: String,
    /// `ZAUTH_LOGIN_PATH`, default [`DEFAULT_LOGIN_PATH`].
    pub login_path: String,
    /// `ZAUTH_REFRESH_PATH`, default [`DEFAULT_REFRESH_PATH`].
    pub refresh_path: String,
}

impl ZauthConfig {
    /// Config with the default audience and endpoint paths.
    pub fn new(base_url: impl Into<String>, machine_id: Uuid) -> Self {
        Self {
            base_url: base_url.into(),
            machine_id,
            audience: DEFAULT_AUDIENCE.to_string(),
            challenge_path: DEFAULT_CHALLENGE_PATH.to_string(),
            login_path: DEFAULT_LOGIN_PATH.to_string(),
            refresh_path: DEFAULT_REFRESH_PATH.to_string(),
        }
    }

    fn url(&self, path: &str) -> String {
        let base = self.base_url.trim_end_matches('/');
        if path.starts_with('/') {
            format!("{base}{path}")
        } else {
            format!("{base}/{path}")
        }
    }
}

/// Signs zauth login challenges with the machine key.
pub trait ChallengeSigner: Send + Sync {
    /// Sign the base64 `challenge` of the challenge endpoint; returns the
    /// hex signature `POST /v1/auth/login/machine` expects.
    fn sign_challenge(&self, challenge_b64: &str) -> Result<String, ZauthError>;
}

/// Entity type of a zid challenge (zauth `zid-crypto` `EntityType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[repr(u8)]
pub enum EntityType {
    Machine = 0x01,
    Wallet = 0x02,
    Email = 0x03,
}

/// The zid `Challenge` zauth sends, base64 of its JSON.
#[derive(Debug, Clone, Deserialize)]
pub struct Challenge {
    pub challenge_id: Uuid,
    pub entity_id: Uuid,
    pub entity_type: EntityType,
    pub purpose: String,
    pub aud: String,
    pub iat: u64,
    pub exp: u64,
    pub nonce: [u8; 32],
}

impl Challenge {
    /// Decode the base64 challenge of `GET /v1/auth/challenge`.
    pub fn from_base64(challenge_b64: &str) -> Result<Self, ZauthError> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(challenge_b64.trim())
            .map_err(|_| err("zauth challenge is not base64"))?;
        serde_json::from_slice(&bytes)
            .map_err(|e| err(format!("zauth challenge is not a zid challenge: {e}")))
    }
}

/// The 130-byte message a machine key signs for a challenge, byte for byte
/// zauth's `zid_crypto::canonicalize_challenge`:
/// version (1) = 0x01, challenge_id (16), entity_id (16), entity_type (1),
/// purpose (16, zero padded), aud (32, zero padded), iat (8, big-endian),
/// exp (8, big-endian), nonce (32).
pub fn canonicalize_challenge(challenge: &Challenge) -> [u8; 130] {
    let mut message = [0u8; 130];
    message[0] = 0x01;
    message[1..17].copy_from_slice(challenge.challenge_id.as_bytes());
    message[17..33].copy_from_slice(challenge.entity_id.as_bytes());
    message[33] = challenge.entity_type as u8;
    let purpose = challenge.purpose.as_bytes();
    let purpose_len = purpose.len().min(16);
    message[34..34 + purpose_len].copy_from_slice(&purpose[..purpose_len]);
    let aud = challenge.aud.as_bytes();
    let aud_len = aud.len().min(32);
    message[50..50 + aud_len].copy_from_slice(&aud[..aud_len]);
    message[82..90].copy_from_slice(&challenge.iat.to_be_bytes());
    message[90..98].copy_from_slice(&challenge.exp.to_be_bytes());
    message[98..130].copy_from_slice(&challenge.nonce);
    message
}

/// The signing context zauth verifies login challenges under.
pub fn machine_challenge_context() -> Result<zid::SigningContext, ZauthError> {
    zid::SigningContext::new(zid::SigningRole::Machine, MACHINE_CHALLENGE_PURPOSE)
        .map_err(|e| err(format!("zid signing context: {e}")))
}

/// Signs challenges with a zid machine key pair.
///
/// zid 0.9 derives machine keys from the identity's 32-byte Neural Key, the
/// identity and machine ids and the key epoch; that seed is the secret
/// (`ZAUTH_MACHINE_KEY`). The derived key pair is zeroized on drop.
pub struct ZidMachineSigner {
    machine_id: Uuid,
    keypair: zid::MachineKeyPair,
}

impl ZidMachineSigner {
    /// Derive the machine key from the hex Neural Key seed (64 hex digits).
    pub fn from_hex_seed(
        seed_hex: &str,
        identity_id: Uuid,
        machine_id: Uuid,
        epoch: u64,
    ) -> Result<Self, ZauthError> {
        let mut seed = [0u8; 32];
        hex::decode_to_slice(seed_hex.trim(), &mut seed).map_err(|_| {
            err("ZAUTH_MACHINE_KEY must be the 32-byte machine key seed as 64 hex digits")
        })?;
        let neural_key = zid::NeuralKey::from_bytes(&seed);
        seed.iter_mut().for_each(|b| *b = 0);
        let keypair = zid::derive_machine_keypair(
            &neural_key,
            zid::IdentityId::new(*identity_id.as_bytes()),
            zid::MachineId::new(*machine_id.as_bytes()),
            epoch,
            zid::MachineKeyCapabilities::SIGN,
        )
        .map_err(|e| err(format!("deriving the zauth machine key failed: {e}")))?;
        Ok(Self {
            machine_id,
            keypair,
        })
    }

    /// The public key zauth must have enrolled for this machine.
    pub fn public_key(&self) -> zid::MachinePublicKey {
        self.keypair.public_key()
    }
}

impl ChallengeSigner for ZidMachineSigner {
    fn sign_challenge(&self, challenge_b64: &str) -> Result<String, ZauthError> {
        let challenge = Challenge::from_base64(challenge_b64)?;
        if challenge.entity_type != EntityType::Machine || challenge.entity_id != self.machine_id {
            return Err(err(format!(
                "zauth sent a challenge for {:?} {}, not for machine {}; not signing it",
                challenge.entity_type, challenge.entity_id, self.machine_id
            )));
        }
        let message = canonicalize_challenge(&challenge);
        let signature = self
            .keypair
            .sign(&machine_challenge_context()?, &message)
            .map_err(|e| err(format!("signing the zauth challenge failed: {e}")))?;
        Ok(hex::encode(signature.to_bytes()))
    }
}

#[derive(Clone)]
struct Session {
    access_token: String,
    exp: i64,
    refresh_token: Option<String>,
    session_id: Option<Uuid>,
}

struct ZauthSource {
    http: reqwest::Client,
    config: ZauthConfig,
    signer: Arc<dyn ChallengeSigner>,
    session: tokio::sync::Mutex<Option<Session>>,
}

enum Source {
    Zauth(Box<ZauthSource>),
    Static(String),
}

/// The zauth token aura-gateway presents to z-billing. Cheap to clone; all
/// clones share one cached token.
#[derive(Clone)]
pub struct BillingAuth {
    source: Arc<Source>,
}

impl fmt::Debug for BillingAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.source.as_ref() {
            Source::Zauth(zauth) => f
                .debug_struct("BillingAuth")
                .field("zauth", &zauth.config.base_url)
                .field("machine_id", &zauth.config.machine_id)
                .field("audience", &zauth.config.audience)
                .finish_non_exhaustive(),
            Source::Static(_) => f.write_str("BillingAuth(static)"),
        }
    }
}

#[derive(Deserialize)]
struct ChallengeAnswer {
    challenge_id: Uuid,
    challenge: String,
}

#[derive(Deserialize)]
struct TokenAnswer {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    session_id: Option<Uuid>,
    #[serde(default)]
    expires_at: Option<String>,
}

#[derive(Deserialize)]
struct TokenClaims {
    #[serde(default)]
    aud: Option<Audience>,
    #[serde(default)]
    exp: Option<i64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

impl Audience {
    fn contains(&self, wanted: &str) -> bool {
        match self {
            Audience::One(aud) => aud == wanted,
            Audience::Many(auds) => auds.iter().any(|aud| aud == wanted),
        }
    }

    fn describe(&self) -> String {
        match self {
            Audience::One(aud) => aud.clone(),
            Audience::Many(auds) => auds.join(","),
        }
    }
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

fn truncate(body: &str) -> String {
    let mut end = body.len().min(MAX_LOGGED_BODY);
    while !body.is_char_boundary(end) {
        end -= 1;
    }
    body[..end].to_string()
}

impl BillingAuth {
    /// Sign in to zauth as `config.machine_id`, signing with `signer`.
    pub fn zauth(
        http: reqwest::Client,
        config: ZauthConfig,
        signer: Arc<dyn ChallengeSigner>,
    ) -> Self {
        Self {
            source: Arc::new(Source::Zauth(Box::new(ZauthSource {
                http,
                config,
                signer,
                session: tokio::sync::Mutex::new(None),
            }))),
        }
    }

    /// A fixed token, for tests against a mock z-billing only. Production
    /// always signs in to zauth; no setting selects this.
    pub fn static_token_for_tests(token: impl Into<String>) -> Self {
        Self {
            source: Arc::new(Source::Static(token.into())),
        }
    }

    /// A token with more than 60 seconds left: the cached one, a refreshed
    /// one, or one from a new challenge login.
    pub async fn token(&self) -> Result<String, ZauthError> {
        let (http, config, signer, session) = match self.source.as_ref() {
            Source::Static(token) => return Ok(token.clone()),
            Source::Zauth(zauth) => (&zauth.http, &zauth.config, &zauth.signer, &zauth.session),
        };

        // One sign-in at a time; the others wait and reuse its token.
        let mut cached = session.lock().await;
        if let Some(current) = cached.as_ref() {
            if current.exp - now_secs() > RENEW_BEFORE_EXPIRY_SECS {
                return Ok(current.access_token.clone());
            }
        }

        let mut renewed = None;
        if let Some(current) = cached.as_ref() {
            if let (Some(refresh_token), Some(session_id)) =
                (current.refresh_token.as_deref(), current.session_id)
            {
                match refresh(http, config, refresh_token, session_id).await {
                    Ok(session) => renewed = Some(session),
                    Err(e) => tracing::warn!(
                        error = %e,
                        "zauth token refresh failed; signing in again with the machine key"
                    ),
                }
            }
        }
        let renewed = match renewed {
            Some(session) => Ok(session),
            None => login(http, config, signer.as_ref()).await,
        };

        match renewed {
            Ok(session) => {
                let token = session.access_token.clone();
                *cached = Some(session);
                Ok(token)
            }
            Err(e) => match cached.as_ref() {
                // zauth is down but the old token still has time: use it.
                Some(current) if current.exp - now_secs() > MIN_REMAINING_SECS => {
                    tracing::warn!(
                        error = %e,
                        seconds_left = current.exp - now_secs(),
                        "zauth renewal failed; using the cached token until it nears expiry"
                    );
                    Ok(current.access_token.clone())
                }
                _ => {
                    *cached = None;
                    Err(e)
                }
            },
        }
    }

    /// Drop `token` after z-billing refused it with 401, so the next
    /// [`token`](Self::token) signs in again. A token another caller
    /// already replaced is left alone.
    pub async fn invalidate(&self, token: &str) {
        if let Source::Zauth(zauth) = self.source.as_ref() {
            let mut cached = zauth.session.lock().await;
            if cached.as_ref().is_some_and(|s| s.access_token == token) {
                *cached = None;
            }
        }
    }
}

async fn read_answer<T: serde::de::DeserializeOwned>(
    response: Result<reqwest::Response, reqwest::Error>,
    what: &str,
) -> Result<T, ZauthError> {
    let response = response.map_err(|e| err(format!("zauth {what} unreachable: {e}")))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(err(format!(
            "zauth {what} failed ({status}): {}",
            truncate(&body)
        )));
    }
    response
        .json::<T>()
        .await
        .map_err(|e| err(format!("zauth {what} answer unreadable: {e}")))
}

async fn login(
    http: &reqwest::Client,
    config: &ZauthConfig,
    signer: &dyn ChallengeSigner,
) -> Result<Session, ZauthError> {
    let challenge: ChallengeAnswer = read_answer(
        http.get(config.url(&config.challenge_path))
            .query(&[("machine_id", config.machine_id.to_string())])
            .timeout(ZAUTH_REQUEST_TIMEOUT)
            .send()
            .await,
        "challenge",
    )
    .await?;

    let signature = signer.sign_challenge(&challenge.challenge)?;

    let answer: TokenAnswer = read_answer(
        http.post(config.url(&config.login_path))
            .timeout(ZAUTH_REQUEST_TIMEOUT)
            .json(&serde_json::json!({
                "challenge_id": challenge.challenge_id,
                "machine_id": config.machine_id,
                "signature": signature,
                "audience": config.audience,
            }))
            .send()
            .await,
        "machine login",
    )
    .await?;

    let session = session_from(config, answer, None)?;
    tracing::info!(
        machine_id = %config.machine_id,
        audience = %config.audience,
        expires_in = session.exp - now_secs(),
        "Signed in to zauth for z-billing"
    );
    Ok(session)
}

async fn refresh(
    http: &reqwest::Client,
    config: &ZauthConfig,
    refresh_token: &str,
    session_id: Uuid,
) -> Result<Session, ZauthError> {
    let answer: TokenAnswer = read_answer(
        http.post(config.url(&config.refresh_path))
            .timeout(ZAUTH_REQUEST_TIMEOUT)
            .json(&serde_json::json!({
                "refresh_token": refresh_token,
                "session_id": session_id,
                "machine_id": config.machine_id,
            }))
            .send()
            .await,
        "refresh",
    )
    .await?;
    let session = session_from(config, answer, Some(session_id))?;
    tracing::debug!(
        expires_in = session.exp - now_secs(),
        "Refreshed the zauth token for z-billing"
    );
    Ok(session)
}

/// Check the issued token and work out when it expires.
fn session_from(
    config: &ZauthConfig,
    answer: TokenAnswer,
    known_session_id: Option<Uuid>,
) -> Result<Session, ZauthError> {
    let claims = token_claims(&answer.access_token)?;
    match &claims.aud {
        Some(aud) if aud.contains(&config.audience) => {}
        Some(aud) => {
            return Err(err(format!(
                "zauth issued a token for audience '{}', not '{}': zauth must issue {} tokens \
                 to machine {}",
                aud.describe(),
                config.audience,
                config.audience,
                config.machine_id
            )))
        }
        None => {
            return Err(err(format!(
                "zauth issued a token without an audience; z-billing needs '{}'",
                config.audience
            )))
        }
    }

    let exp = claims
        .exp
        .or_else(|| {
            answer
                .expires_at
                .as_deref()
                .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                .map(|at| at.timestamp())
        })
        .ok_or_else(|| err("zauth issued a token without an expiry"))?;
    let left = exp - now_secs();
    if left <= MIN_REMAINING_SECS {
        return Err(err(format!(
            "zauth issued a token that expires in {left}s; at least {MIN_REMAINING_SECS}s needed"
        )));
    }

    Ok(Session {
        access_token: answer.access_token,
        exp,
        refresh_token: answer.refresh_token,
        session_id: answer.session_id.or(known_session_id),
    })
}

/// Read the claims of a JWT without checking its signature: z-billing
/// checks it; aura-gateway only needs `aud` and `exp` to manage its cache.
fn token_claims(token: &str) -> Result<TokenClaims, ZauthError> {
    let payload = token
        .split('.')
        .nth(1)
        .ok_or_else(|| err("zauth access token is not a JWT"))?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(|_| err("zauth access token payload is not base64url"))?;
    serde_json::from_slice(&bytes).map_err(|e| err(format!("zauth access token claims: {e}")))
}

#[cfg(test)]
mod tests;
