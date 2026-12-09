//! JavaScript bindings (wasm-bindgen) over the native API of this crate.
//!
//! Structured results cross the boundary as JSON strings, which the page
//! parses with its own TypeScript types (web/src/crypto/zid.ts). Errors
//! become JS `Error`s whose message is safe to show.

use uuid::Uuid;
use wasm_bindgen::prelude::*;

use crate::device::{inspect_enrollment_token, Device};
use crate::enrollment::prepare_enrollment;
use crate::error::WebError;
use crate::identity::{create_identity, recover_identity, DeviceLabel};
use crate::opaque::{Login, Registration};
use crate::upgrade::upgrade_identity;
use crate::vault::KdfParams;

fn js(e: WebError) -> JsError {
    JsError::new(&e.to_string())
}

fn json<T: serde::Serialize>(value: &T) -> Result<String, JsError> {
    serde_json::to_string(value).map_err(|e| js(e.into()))
}

fn label(device_json: &str) -> Result<DeviceLabel, JsError> {
    serde_json::from_str(device_json).map_err(|e| js(e.into()))
}

fn uuid(s: &str) -> Result<Uuid, JsError> {
    Uuid::parse_str(s.trim()).map_err(|_| js(WebError::InvalidInput("Invalid account ID".into())))
}

fn shards(shards_json: &str) -> Result<Vec<String>, JsError> {
    serde_json::from_str(shards_json).map_err(|e| js(e.into()))
}

fn unix_seconds(now: f64) -> Result<u64, JsError> {
    if !now.is_finite() || now < 0.0 {
        return Err(js(WebError::InvalidInput("Invalid clock".into())));
    }
    Ok(now as u64)
}

/// Create a self-custody identity; returns `CreatedIdentity` JSON.
#[wasm_bindgen(js_name = createIdentity)]
pub fn create_identity_js(
    device_json: &str,
    namespace_name: &str,
    passphrase: &str,
    now: f64,
) -> Result<String, JsError> {
    let created = create_identity(
        &label(device_json)?,
        namespace_name,
        passphrase,
        unix_seconds(now)?,
        KdfParams::DEFAULT,
    )
    .map_err(js)?;
    json(&created)
}

/// Recover an identity onto this browser; returns `CreatedIdentity` JSON.
#[wasm_bindgen(js_name = recoverIdentity)]
pub fn recover_identity_js(
    identity_id: &str,
    shards_json: &str,
    device_json: &str,
    passphrase: &str,
    now: f64,
) -> Result<String, JsError> {
    let recovered = recover_identity(
        uuid(identity_id)?,
        &shards(shards_json)?,
        &label(device_json)?,
        passphrase,
        unix_seconds(now)?,
        KdfParams::DEFAULT,
    )
    .map_err(js)?;
    json(&recovered)
}

/// Keys and request body of a managed identity's upgrade to self-custody;
/// returns `CreatedIdentity` JSON whose `request` is the upgrade body.
#[wasm_bindgen(js_name = upgradeIdentity)]
pub fn upgrade_identity_js(
    identity_id: &str,
    device_json: &str,
    passphrase: &str,
    now: f64,
) -> Result<String, JsError> {
    let upgrade = upgrade_identity(
        uuid(identity_id)?,
        &label(device_json)?,
        passphrase,
        unix_seconds(now)?,
        KdfParams::DEFAULT,
    )
    .map_err(js)?;
    json(&upgrade)
}

/// Prepare this browser to join an identity; returns `PreparedEnrollment` JSON.
#[wasm_bindgen(js_name = prepareEnrollment)]
pub fn prepare_enrollment_js(
    identity_id: &str,
    device_json: &str,
    passphrase: &str,
) -> Result<String, JsError> {
    let prepared = prepare_enrollment(
        uuid(identity_id)?,
        &label(device_json)?,
        passphrase,
        KdfParams::DEFAULT,
    )
    .map_err(js)?;
    json(&prepared)
}

/// Decode a device code; returns `EnrollmentSummary` JSON.
#[wasm_bindgen(js_name = inspectEnrollmentToken)]
pub fn inspect_enrollment_token_js(token: &str) -> Result<String, JsError> {
    json(&inspect_enrollment_token(token).map_err(js)?)
}

/// A device unlocked with its passphrase. Call `free()` to wipe it.
#[wasm_bindgen]
pub struct UnlockedDevice {
    inner: Device,
}

#[wasm_bindgen]
impl UnlockedDevice {
    /// Open a stored vault.
    pub fn unlock(vault_json: &str, passphrase: &str) -> Result<UnlockedDevice, JsError> {
        Ok(UnlockedDevice {
            inner: Device::unlock(vault_json, passphrase).map_err(js)?,
        })
    }

    /// Identity ID.
    #[wasm_bindgen(getter, js_name = identityId)]
    pub fn identity_id(&self) -> String {
        self.inner.meta().identity_id.to_string()
    }

    /// Machine ID.
    #[wasm_bindgen(getter, js_name = machineId)]
    pub fn machine_id(&self) -> String {
        self.inner.meta().machine_id.to_string()
    }

    /// Whether this device stores two recovery shards.
    #[wasm_bindgen(getter, js_name = hasShards)]
    pub fn has_shards(&self) -> bool {
        self.inner.meta().has_shards
    }

    /// Machine key fingerprint.
    #[wasm_bindgen(getter)]
    pub fn fingerprint(&self) -> String {
        self.inner.fingerprint()
    }

    /// Sign a base64 login challenge; returns hex.
    #[wasm_bindgen(js_name = signChallenge)]
    pub fn sign_challenge(&self, challenge_b64: &str) -> Result<String, JsError> {
        self.inner.sign_challenge(challenge_b64).map_err(js)
    }

    /// Authorize a device code; returns the enroll request body JSON.
    #[wasm_bindgen(js_name = authorizeEnrollment)]
    pub fn authorize_enrollment(
        &self,
        token: &str,
        shards_json: &str,
        now: f64,
    ) -> Result<String, JsError> {
        let body = self
            .inner
            .authorize_enrollment(token, &shards(shards_json)?, unix_seconds(now)?)
            .map_err(js)?;
        json(&body)
    }

    /// Vault JSON re-encrypted under a new passphrase.
    pub fn reseal(&self, new_passphrase: &str) -> Result<String, JsError> {
        self.inner
            .reseal(new_passphrase, KdfParams::DEFAULT)
            .map_err(js)
    }
}

/// OPAQUE registration in progress.
#[wasm_bindgen]
pub struct OpaqueRegistration {
    inner: Registration,
}

#[wasm_bindgen]
impl OpaqueRegistration {
    /// Start registering `password`.
    #[wasm_bindgen(constructor)]
    pub fn new(password: &str) -> Result<OpaqueRegistration, JsError> {
        Ok(OpaqueRegistration {
            inner: Registration::start(password).map_err(js)?,
        })
    }

    /// Base64 `registration_request`.
    #[wasm_bindgen(getter)]
    pub fn request(&self) -> String {
        self.inner.request().to_string()
    }

    /// Finish; returns the base64 `registration_upload`. Consumes this object.
    pub fn finish(self, password: &str, response_b64: &str) -> Result<String, JsError> {
        self.inner.finish(password, response_b64).map_err(js)
    }
}

/// OPAQUE login in progress.
#[wasm_bindgen]
pub struct OpaqueLogin {
    inner: Login,
}

#[wasm_bindgen]
impl OpaqueLogin {
    /// Start signing in with `password`.
    #[wasm_bindgen(constructor)]
    pub fn new(password: &str) -> Result<OpaqueLogin, JsError> {
        Ok(OpaqueLogin {
            inner: Login::start(password).map_err(js)?,
        })
    }

    /// Base64 `credential_request`.
    #[wasm_bindgen(getter)]
    pub fn request(&self) -> String {
        self.inner.request().to_string()
    }

    /// Finish; returns the base64 `credential_finalization`. Consumes this object.
    pub fn finish(self, password: &str, response_b64: &str) -> Result<String, JsError> {
        self.inner.finish(password, response_b64).map_err(js)
    }
}
