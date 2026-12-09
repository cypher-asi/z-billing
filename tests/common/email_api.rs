//! HTTP client side of email sign-up, login and account flows, for tests.
//!
//! Wire contract (base64 standard in JSON): requests carry opaque-ke's
//! binary `serialize()` bytes, responses are JSON-serialized opaque-ke
//! messages.

#![allow(dead_code)] // Each test binary uses a different subset.

use base64::prelude::*;
use opaque_ke::{
    ClientLogin, ClientLoginFinishParameters, ClientRegistration,
    ClientRegistrationFinishParameters, ClientRegistrationStartResult, CredentialResponse,
    RegistrationResponse,
};
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;
use zid_crypto::{
    canonicalize_challenge, canonicalize_identity_creation_message,
    derive_identity_signing_keypair, derive_machine_keypair, generate_neural_key, sign_as_identity,
    sign_as_machine, Challenge, MachineKeyCapabilities, SignaturePurpose, ZeroAuthOpaque,
};
use zid_server::email::{CapturedEmails, EmailConfig, EmailProvider};

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// `SERVICE_MASTER_KEY` of the servers started here.
pub const MASTER_KEY: [u8; 32] = [7u8; 32];

/// Minimum reply of enumeration-safe endpoints on test servers whose test
/// does not measure it, so sign-ups do not wait the production padding.
pub const FAST_REPLY: std::time::Duration = std::time::Duration::from_millis(20);

/// A zid-server on a fresh Postgres database, serving on a local port.
pub struct Api {
    pub http: Client,
    pub base: String,
    /// Emails the server sent (empty when the test chose another provider).
    pub outbox: CapturedEmails,
    /// The server's database, for tests that inspect or age stored state.
    pub database_url: String,
}

impl Api {
    /// Server whose emails land in [`Api::outbox`].
    pub async fn start() -> TestResult<Self> {
        Self::start_with_email(EmailConfig::log()).await
    }

    /// Server whose emails land in the returned outbox (also [`Api::outbox`]).
    pub async fn start_capturing() -> TestResult<(Self, CapturedEmails)> {
        let captured = CapturedEmails::default();
        let mut email = EmailConfig::with_provider(EmailProvider::Capture(captured.clone()));
        email.min_reply = FAST_REPLY;
        Ok((Self::start_with_email(email).await?, captured))
    }

    pub async fn start_with_email(email: EmailConfig) -> TestResult<Self> {
        let url = zid_storage::testing::fresh_database_url().await?;
        Self::start_on_database(&url, email).await
    }

    /// Server on the existing database at `url`, as after a restart. A
    /// `log` provider is swapped for capture with [`FAST_REPLY`], so tests
    /// can open the emailed links.
    pub async fn start_on_database(url: &str, email: EmailConfig) -> TestResult<Self> {
        let storage =
            zid_server::config::StorageConfig::Postgres(zid_storage::testing::test_config(url));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let mut config = zid_server::embedded_config(address, MASTER_KEY, storage);
        let (email, outbox) = with_outbox(email);
        config.email = email;
        // Started here, so a startup failure is this call's error instead of
        // a reset connection on the first request.
        let server = zid_server::start(listener, config).await?;
        tokio::spawn(server.run());
        Ok(Self {
            http: Client::new(),
            base: format!("http://{address}"),
            outbox,
            database_url: url.to_string(),
        })
    }

    pub async fn post(&self, path: &str, body: &Value, token: Option<&str>) -> (StatusCode, Value) {
        let mut request = self.http.post(format!("{}{path}", self.base)).json(body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.expect("request");
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    pub async fn get(&self, path: &str, token: Option<&str>) -> (StatusCode, Value) {
        let mut request = self.http.get(format!("{}{path}", self.base));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.expect("request");
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }

    pub async fn ok(&self, path: &str, body: &Value, token: Option<&str>) -> TestResult<Value> {
        let (status, value) = self.post(path, body, token).await;
        if !status.is_success() {
            return Err(format!("POST {path} returned {status}: {value}").into());
        }
        Ok(value)
    }

    pub async fn current_identity(&self, token: &str) -> TestResult<String> {
        let (status, body) = self.get("/v1/identity", Some(token)).await;
        if status != StatusCode::OK {
            return Err(format!("GET /v1/identity returned {status}: {body}").into());
        }
        Ok(field(&body, "identity_id")?.to_string())
    }
}

/// The config to start with and the outbox its emails land in.
fn with_outbox(mut email: EmailConfig) -> (EmailConfig, CapturedEmails) {
    match &email.provider {
        EmailProvider::Capture(captured) => {
            let captured = captured.clone();
            (email, captured)
        }
        EmailProvider::Log => {
            let captured = CapturedEmails::default();
            email.provider = EmailProvider::Capture(captured.clone());
            email.min_reply = FAST_REPLY;
            (email, captured)
        }
        _ => (email, CapturedEmails::default()),
    }
}

pub fn field<'a>(value: &'a Value, name: &str) -> TestResult<&'a str> {
    value[name]
        .as_str()
        .ok_or_else(|| format!("missing {name} in {value}").into())
}

pub fn decode_b64(value: &Value, name: &str) -> TestResult<Vec<u8>> {
    Ok(BASE64_STANDARD.decode(field(value, name)?)?)
}

pub fn b64(bytes: &[u8]) -> String {
    BASE64_STANDARD.encode(bytes)
}

pub fn start_registration(password: &str) -> ClientRegistrationStartResult<ZeroAuthOpaque> {
    ClientRegistration::<ZeroAuthOpaque>::start(&mut rand::rngs::OsRng, password.as_bytes())
        .expect("registration start")
}

/// Client registration finish from a server `registration_response` field.
pub fn finish_registration(
    start: ClientRegistrationStartResult<ZeroAuthOpaque>,
    password: &str,
    init: &Value,
) -> TestResult<Vec<u8>> {
    let response: RegistrationResponse<ZeroAuthOpaque> =
        serde_json::from_slice(&decode_b64(init, "registration_response")?)?;
    let finish = start.state.finish(
        &mut rand::rngs::OsRng,
        password.as_bytes(),
        response,
        ClientRegistrationFinishParameters::default(),
    )?;
    Ok(finish.message.serialize().to_vec())
}

/// OPAQUE registration against `{prefix}/init` and `{prefix}/finish`.
pub async fn register(
    api: &Api,
    prefix: &str,
    email: &str,
    password: &str,
    token: Option<&str>,
) -> TestResult<Value> {
    let start = start_registration(password);
    let init = json!({
        "email": email,
        "registration_request": b64(&start.message.serialize()),
    });
    let init = api.ok(&format!("{prefix}/init"), &init, token).await?;
    let upload = finish_registration(start, password, &init)?;
    let finish = json!({ "email": email, "registration_upload": b64(&upload) });
    api.ok(&format!("{prefix}/finish"), &finish, token).await
}

/// Start an email sign-up (init + finish); returns the finish answer,
/// `202 {"status": "accepted"}` for every address.
pub async fn start_sign_up(
    api: &Api,
    email: &str,
    password: &str,
) -> TestResult<(StatusCode, Value)> {
    let start = start_registration(password);
    let init = json!({
        "email": email,
        "registration_request": b64(&start.message.serialize()),
    });
    let prefix = "/v1/identity/email/register";
    let init = api.ok(&format!("{prefix}/init"), &init, None).await?;
    let upload = finish_registration(start, password, &init)?;
    let finish = json!({ "email": email, "registration_upload": b64(&upload) });
    Ok(api.post(&format!("{prefix}/finish"), &finish, None).await)
}

/// Token of the `count`-th email (1-based) sent to `to` (any case: the
/// server sends to the lowercased address).
pub async fn emailed_token(api: &Api, to: &str, count: usize) -> TestResult<String> {
    let to = to.trim().to_lowercase();
    let timeout = std::time::Duration::from_secs(5);
    let emails = api.outbox.wait_for(&to, count, timeout).await;
    let email = emails
        .get(count - 1)
        .ok_or_else(|| format!("expected {count} emails to {to}, got {}", emails.len()))?;
    link_token(&email.text)
}

/// Email sign-up completed the way a person does it: sign up, open the
/// emailed link, sign in. Returns the login response plus `identity_id`.
pub async fn sign_up(api: &Api, email: &str, password: &str) -> TestResult<Value> {
    let recipient = email.trim().to_lowercase();
    let before = api
        .outbox
        .all()
        .iter()
        .filter(|m| m.to == recipient)
        .count();
    let (status, body) = start_sign_up(api, email, password).await?;
    if status != StatusCode::ACCEPTED {
        return Err(format!("sign-up finish returned {status}: {body}").into());
    }
    let token = emailed_token(api, email, before + 1).await?;
    open_sign_up_link(api, &token, field(&body, "pending_sign_up_secret")?).await?;
    let mut session = login_response(api, email, password).await?;
    let identity_id = api
        .current_identity(field(&session, "access_token")?)
        .await?;
    session["identity_id"] = Value::String(identity_id);
    Ok(session)
}

/// Open a sign-up link from the client that started the sign-up, which
/// holds `secret` (the `pending_sign_up_secret` of the finish answer).
pub async fn open_sign_up_link(api: &Api, token: &str, secret: &str) -> TestResult<Value> {
    let body = json!({ "token": token, "pending_sign_up_secret": secret });
    api.ok("/v1/auth/email/verify", &body, None).await
}

/// Let the next sign-up email to `email` go out at once, as after the
/// per-address cooldown (`EMAIL_TOKEN_COOLDOWN_SECS`).
pub async fn end_sign_up_cooldown(api: &Api, email: &str) -> TestResult {
    use zid_methods::email_token::{
        address_pace_key, ActiveEmailToken, EmailTokenPurpose, EMAIL_TOKEN_COOLDOWN_SECS,
    };
    use zid_storage::{Storage, CF_EMAIL_TOKENS_BY_ADDRESS};
    let cipher = zid_storage::StorageCipher::from_master_key(&MASTER_KEY)?;
    let config = zid_storage::testing::test_config(&api.database_url);
    let storage = zid_storage::EncryptedStorage::postgres(&config, cipher).await?;
    let key = address_pace_key(EmailTokenPurpose::CompleteSignUp, &email.to_lowercase());
    let slot: Option<ActiveEmailToken> = storage.get(CF_EMAIL_TOKENS_BY_ADDRESS, &key).await?;
    let mut slot = slot.ok_or("no sign-up email to that address yet")?;
    slot.issued_at -= EMAIL_TOKEN_COOLDOWN_SECS;
    storage.put(CF_EMAIL_TOKENS_BY_ADDRESS, &key, &slot).await?;
    Ok(())
}

/// Login step 1; returns the client state, the server's response and its state id.
pub async fn login_init(
    api: &Api,
    email: &str,
    password: &str,
) -> TestResult<(
    ClientLogin<ZeroAuthOpaque>,
    CredentialResponse<ZeroAuthOpaque>,
    String,
)> {
    let start = ClientLogin::<ZeroAuthOpaque>::start(&mut rand::rngs::OsRng, password.as_bytes())?;
    let init = json!({
        "email": email,
        "credential_request": b64(&start.message.serialize()),
    });
    let init = api.ok("/v1/auth/login/email/init", &init, None).await?;
    let response = serde_json::from_slice(&decode_b64(&init, "credential_response")?)?;
    let state_id = field(&init, "login_state_id")?.to_string();
    Ok((start.state, response, state_id))
}

pub async fn login_finish(api: &Api, state_id: &str, finalization: &[u8]) -> (StatusCode, Value) {
    let body = json!({
        "login_state_id": state_id,
        "credential_finalization": b64(finalization),
    });
    api.post("/v1/auth/login/email/finish", &body, None).await
}

/// Full email login; returns the access token, or an error when the
/// password does not open the account.
pub async fn login(api: &Api, email: &str, password: &str) -> TestResult<String> {
    let body = login_response(api, email, password).await?;
    Ok(field(&body, "access_token")?.to_string())
}

/// Full email login; returns the login response.
pub async fn login_response(api: &Api, email: &str, password: &str) -> TestResult<Value> {
    let (client, response, state_id) = login_init(api, email, password).await?;
    let finish = client.finish(
        &mut rand::rngs::OsRng,
        password.as_bytes(),
        response,
        ClientLoginFinishParameters::default(),
    )?;
    let (status, body) = login_finish(api, &state_id, &finish.message.serialize()).await;
    if status != StatusCode::OK {
        return Err(format!("email login returned {status}: {body}").into());
    }
    Ok(body)
}

/// The token of the link in an email body.
pub fn link_token(text: &str) -> TestResult<String> {
    let start = text.find("token=").ok_or("no link in email")? + "token=".len();
    let token: String = text[start..]
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .collect();
    Ok(token)
}

/// Create a self-sovereign identity with one machine and log that machine
/// in; returns (identity_id, access_token).
pub async fn create_self_custody_identity(api: &Api) -> TestResult<(String, String)> {
    let (identity_id, machine_id) = (Uuid::new_v4(), Uuid::new_v4());
    let neural_key = generate_neural_key()?;
    let (identity_public_key, identity_key) =
        derive_identity_signing_keypair(&neural_key, &identity_id)?;
    let machine = derive_machine_keypair(
        &neural_key,
        &identity_id,
        &machine_id,
        0,
        MachineKeyCapabilities::AUTHENTICATE | MachineKeyCapabilities::SIGN,
    )?;
    let machine_public_key = machine.public_key().to_bytes();
    let created_at = chrono::Utc::now().timestamp() as u64;
    let message = canonicalize_identity_creation_message(
        &identity_id,
        &identity_public_key,
        &machine_id,
        &machine_public_key,
        created_at,
    );
    let signature = sign_as_identity(&identity_key, SignaturePurpose::IdentityCreation, &message)?;
    let request = json!({
        "identity_id": identity_id,
        "identity_signing_public_key": hex::encode(&identity_public_key),
        "authorization_signature": hex::encode(&signature),
        "machine_key": {
            "machine_id": machine_id,
            "public_key": hex::encode(&machine_public_key),
            "capabilities": ["AUTHENTICATE", "SIGN"],
            "device_name": "Test Device",
            "device_platform": "TEST"
        },
        "namespace_name": "Personal",
        "created_at": created_at
    });
    api.ok("/v1/identity", &request, None).await?;

    let path = format!("/v1/auth/challenge?machine_id={machine_id}");
    let (_, challenge) = api.get(&path, None).await;
    let decoded: Challenge = serde_json::from_slice(&decode_b64(&challenge, "challenge")?)?;
    let signature = sign_as_machine(
        &machine,
        SignaturePurpose::MachineChallenge,
        &canonicalize_challenge(&decoded),
    )?;
    let login = json!({
        "challenge_id": field(&challenge, "challenge_id")?,
        "machine_id": machine_id,
        "signature": hex::encode(&signature),
    });
    let session = api.ok("/v1/auth/login/machine", &login, None).await?;
    Ok((
        identity_id.to_string(),
        field(&session, "access_token")?.to_string(),
    ))
}
