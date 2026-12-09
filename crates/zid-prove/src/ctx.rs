//! State shared by the proof suites and the login helpers they reuse.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::api::{field, Api, Reply};
use crate::keys::Machine;
use crate::report::Report;

/// Everything a suite needs: the server, the report and the run's labels.
pub struct Ctx {
    pub api: Api,
    pub report: Report,
    /// Unique per run; every record the proof creates carries it.
    pub run_id: String,
    /// Shared secret of `GET /cron/cleanup`, when the operator passed it.
    pub cron_secret: Option<String>,
    /// The server's published token keys, once fetched.
    pub jwks: Option<Value>,
    /// Identity the server lists in `ADMIN_IDENTITY_IDS`, if the operator
    /// passed one (`ZID_PROVE_ADMIN_IDENTITY_ID`); the admin suite then
    /// registers it and exercises every admin route.
    pub admin_identity_id: Option<Uuid>,
}

impl Ctx {
    /// Name used for namespaces and devices the proof creates.
    pub fn label(&self) -> String {
        format!("zauth-proof TEST DATA {}", self.run_id)
    }

    /// A unique, undeliverable test email address (RFC 2606 domain).
    pub fn test_email(&self, tag: &str) -> String {
        format!("zauth-proof+{}-{tag}@example.com", self.run_id)
    }
}

/// Tokens of one signed-in session.
#[derive(Clone)]
pub struct Session {
    pub access_token: String,
    pub refresh_token: String,
    pub session_id: String,
    pub machine_id: String,
}

impl Session {
    /// Read a login, sign-up or refresh response.
    pub fn from_response(body: &Value) -> Result<Self> {
        Ok(Self {
            access_token: field(body, "access_token")?,
            refresh_token: field(body, "refresh_token")?,
            session_id: field(body, "session_id")?,
            machine_id: field(body, "machine_id")?,
        })
    }

    pub fn token(&self) -> Option<&str> {
        Some(&self.access_token)
    }
}

/// Machine login: fetch a challenge for `machine_id`, sign it with
/// `signer`'s key and exchange the signature for tokens.
pub async fn login_machine(api: &Api, machine_id: Uuid, signer: &Machine) -> Result<Value> {
    let reply = try_login_machine(api, machine_id, signer).await?;
    // A login delayed by the rate-limit wait carries an expired challenge:
    // start over once with a fresh one.
    let reply = if reply.retried && reply.status != 200 {
        try_login_machine(api, machine_id, signer).await?
    } else {
        reply
    };
    if reply.status != 200 {
        bail!(
            "machine login HTTP {} {}: {}",
            reply.status,
            reply.error_code(),
            crate::api::short(&reply.body)
        );
    }
    Ok(reply.body)
}

async fn try_login_machine(api: &Api, machine_id: Uuid, signer: &Machine) -> Result<Reply> {
    let challenge = api
        .get(&format!("/v1/auth/challenge?machine_id={machine_id}"), None)
        .await?
        .expect(200)
        .context("challenge")?;
    let signature = signer.sign_challenge(&field(&challenge, "challenge")?)?;
    let body = json!({
        "challenge_id": field(&challenge, "challenge_id")?,
        "machine_id": machine_id,
        "signature": signature,
    });
    api.post("/v1/auth/login/machine", None, &body).await
}

/// Machine login that returns a [`Session`].
pub async fn machine_session(api: &Api, machine: &Machine) -> Result<Session> {
    let body = login_machine(api, machine.machine_id, machine).await?;
    Session::from_response(&body)
}

/// The identity a token belongs to, via `GET /v1/identity`.
pub async fn identity_of(api: &Api, token: &str) -> Result<Value> {
    api.get("/v1/identity", Some(token)).await?.expect(200)
}
