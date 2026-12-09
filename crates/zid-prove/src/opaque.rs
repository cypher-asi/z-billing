//! Client side of OPAQUE email/password registration and login.
//!
//! The password never leaves the client. Wire format the server expects
//! (all base64 standard): requests carry opaque-ke's binary `serialize()`
//! bytes; the server's responses are JSON-serialized opaque-ke messages.

use anyhow::{anyhow, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use opaque_ke::{
    ClientLogin, ClientLoginFinishParameters, ClientRegistration,
    ClientRegistrationFinishParameters, CredentialResponse, RegistrationResponse,
};
use serde_json::{json, Value};
use uuid::Uuid;
use zid_crypto::ZeroAuthOpaque;

use crate::api::{field, Api};

/// Register `email`/`password` in two round trips at `<prefix>/init|finish`.
///
/// `prefix` is `/v1/identity/email/register` (sign-up, no token, finish
/// answers 202) or `/v1/credentials/email/register` (link to the signed-in
/// identity, 200). `extra` is merged into the finish body. Returns the
/// finish response, which must have status `finish_status`.
pub async fn register(
    api: &Api,
    prefix: &str,
    token: Option<&str>,
    (email, password): (&str, &str),
    extra: Value,
    finish_status: u16,
) -> Result<Value> {
    let mut rng = rand::rngs::OsRng;
    let start = ClientRegistration::<ZeroAuthOpaque>::start(&mut rng, password.as_bytes())
        .map_err(|e| anyhow!("OPAQUE registration start: {e}"))?;
    let init = json!({
        "email": email,
        "registration_request": STANDARD.encode(start.message.serialize()),
    });
    let reply = api
        .post(&format!("{prefix}/init"), token, &init)
        .await?
        .expect(200)
        .context("registration init")?;
    let response_bytes = STANDARD
        .decode(field(&reply, "registration_response")?)
        .context("registration_response is not base64")?;
    let response: RegistrationResponse<ZeroAuthOpaque> =
        serde_json::from_slice(&response_bytes).context("parsing RegistrationResponse")?;
    let finish = start
        .state
        .finish(
            &mut rng,
            password.as_bytes(),
            response,
            ClientRegistrationFinishParameters::default(),
        )
        .map_err(|e| anyhow!("OPAQUE registration finish: {e}"))?;
    let mut body = json!({
        "email": email,
        "registration_upload": STANDARD.encode(finish.message.serialize()),
    });
    merge(&mut body, extra);
    api.post(&format!("{prefix}/finish"), token, &body)
        .await?
        .expect(finish_status)
        .context("registration finish")
}

/// Log in with `email`/`password`; `machine_id` picks a machine of a
/// self-custody identity. Returns the login response (tokens).
pub async fn login(
    api: &Api,
    email: &str,
    password: &str,
    machine_id: Option<Uuid>,
) -> Result<Value> {
    let mut rng = rand::rngs::OsRng;
    let start = ClientLogin::<ZeroAuthOpaque>::start(&mut rng, password.as_bytes())
        .map_err(|e| anyhow!("OPAQUE login start: {e}"))?;
    let init = json!({
        "email": email,
        "credential_request": STANDARD.encode(start.message.serialize()),
    });
    let reply = api
        .post("/v1/auth/login/email/init", None, &init)
        .await?
        .expect(200)
        .context("login init")?;
    let response_bytes = STANDARD
        .decode(field(&reply, "credential_response")?)
        .context("credential_response is not base64")?;
    let response: CredentialResponse<ZeroAuthOpaque> =
        serde_json::from_slice(&response_bytes).context("parsing CredentialResponse")?;
    let finish = start
        .state
        .finish(
            &mut rng,
            password.as_bytes(),
            response,
            ClientLoginFinishParameters::default(),
        )
        .map_err(|_| anyhow!("OPAQUE login finish rejected the server (wrong password?)"))?;
    let body = json!({
        "login_state_id": field(&reply, "login_state_id")?,
        "credential_finalization": STANDARD.encode(finish.message.serialize()),
        "machine_id": machine_id,
    });
    api.post("/v1/auth/login/email/finish", None, &body)
        .await?
        .expect(200)
        .context("login finish")
}

/// Only the first login round trip; returns the server's reply.
pub async fn login_init_only(api: &Api, email: &str) -> Result<Value> {
    let mut rng = rand::rngs::OsRng;
    let start = ClientLogin::<ZeroAuthOpaque>::start(&mut rng, b"Unused-Password-1!")
        .map_err(|e| anyhow!("OPAQUE login start: {e}"))?;
    let init = json!({
        "email": email,
        "credential_request": STANDARD.encode(start.message.serialize()),
    });
    let reply = api
        .post("/v1/auth/login/email/init", None, &init)
        .await?
        .expect(200)
        .context("login init")?;
    let response_bytes = STANDARD
        .decode(field(&reply, "credential_response")?)
        .context("credential_response is not base64")?;
    serde_json::from_slice::<CredentialResponse<ZeroAuthOpaque>>(&response_bytes)
        .context("parsing CredentialResponse")?;
    Ok(reply)
}

fn merge(body: &mut Value, extra: Value) {
    if let (Some(target), Value::Object(source)) = (body.as_object_mut(), extra) {
        target.extend(source);
    }
}
