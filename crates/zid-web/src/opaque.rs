//! OPAQUE client for email + password accounts.
//!
//! The password never leaves the browser. Wire format, matching
//! zid-methods' server side: client messages (`RegistrationRequest`,
//! `RegistrationUpload`, `CredentialRequest`, `CredentialFinalization`) are
//! opaque-ke's own byte encoding; server messages (`RegistrationResponse`,
//! `CredentialResponse`) are serde JSON. Both travel base64-encoded.

use base64::{engine::general_purpose::STANDARD, Engine};
use opaque_ke::{
    ClientLogin, ClientLoginFinishParameters, ClientRegistration,
    ClientRegistrationFinishParameters, CredentialResponse, RegistrationResponse,
};
use zid_crypto::ZeroAuthOpaque;

use crate::error::{Result, WebError};

/// First half of an OPAQUE registration.
pub struct Registration {
    state: ClientRegistration<ZeroAuthOpaque>,
    request: String,
}

/// First half of an OPAQUE login.
pub struct Login {
    state: ClientLogin<ZeroAuthOpaque>,
    request: String,
}

fn check_password(password: &str) -> Result<()> {
    if password.is_empty() {
        return Err(WebError::InvalidInput("Enter a password".into()));
    }
    Ok(())
}

fn decode(b64: &str, what: &str) -> Result<Vec<u8>> {
    STANDARD
        .decode(b64)
        .map_err(|_| WebError::Opaque(format!("The server sent a malformed {what}")))
}

impl Registration {
    /// Start registration; `request()` is the base64 `registration_request`.
    pub fn start(password: &str) -> Result<Registration> {
        check_password(password)?;
        let mut rng = rand::rngs::OsRng;
        let start = ClientRegistration::<ZeroAuthOpaque>::start(&mut rng, password.as_bytes())
            .map_err(|e| WebError::Opaque(format!("Could not start registration: {e}")))?;
        Ok(Registration {
            request: STANDARD.encode(start.message.serialize()),
            state: start.state,
        })
    }

    /// Base64 `registration_request`.
    pub fn request(&self) -> &str {
        &self.request
    }

    /// Finish with the server's base64 `registration_response`; returns the
    /// base64 `registration_upload`.
    pub fn finish(self, password: &str, response_b64: &str) -> Result<String> {
        let bytes = decode(response_b64, "registration response")?;
        let response: RegistrationResponse<ZeroAuthOpaque> = serde_json::from_slice(&bytes)
            .map_err(|_| {
                WebError::Opaque("The server sent a malformed registration response".into())
            })?;
        let mut rng = rand::rngs::OsRng;
        let finish = self
            .state
            .finish(
                &mut rng,
                password.as_bytes(),
                response,
                ClientRegistrationFinishParameters::default(),
            )
            .map_err(|e| WebError::Opaque(format!("Could not finish registration: {e}")))?;
        Ok(STANDARD.encode(finish.message.serialize()))
    }
}

impl Login {
    /// Start a login; `request()` is the base64 `credential_request`.
    pub fn start(password: &str) -> Result<Login> {
        check_password(password)?;
        let mut rng = rand::rngs::OsRng;
        let start = ClientLogin::<ZeroAuthOpaque>::start(&mut rng, password.as_bytes())
            .map_err(|e| WebError::Opaque(format!("Could not start sign-in: {e}")))?;
        Ok(Login {
            request: STANDARD.encode(start.message.serialize()),
            state: start.state,
        })
    }

    /// Base64 `credential_request`.
    pub fn request(&self) -> &str {
        &self.request
    }

    /// Finish with the server's base64 `credential_response`; returns the
    /// base64 `credential_finalization`. A wrong password fails here.
    pub fn finish(self, password: &str, response_b64: &str) -> Result<String> {
        let bytes = decode(response_b64, "sign-in response")?;
        let response: CredentialResponse<ZeroAuthOpaque> = serde_json::from_slice(&bytes)
            .map_err(|_| WebError::Opaque("The server sent a malformed sign-in response".into()))?;
        let mut rng = rand::rngs::OsRng;
        let finish = self
            .state
            .finish(
                &mut rng,
                password.as_bytes(),
                response,
                ClientLoginFinishParameters::default(),
            )
            .map_err(|_| WebError::Opaque("Incorrect email or password".into()))?;
        Ok(STANDARD.encode(finish.message.serialize()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opaque_ke::{
        CredentialFinalization, CredentialRequest, RegistrationRequest, RegistrationUpload,
        ServerLogin, ServerLoginParameters, ServerRegistration, ServerSetup,
    };

    /// Runs the server half exactly as zid-methods does.
    #[test]
    fn registration_and_login_interoperate_with_the_server_encoding() {
        let mut rng = rand::rngs::OsRng;
        let setup = ServerSetup::<ZeroAuthOpaque>::new(&mut rng);
        let email = b"user@example.com";

        let reg = Registration::start("hunter2hunter2").unwrap();
        let req = RegistrationRequest::<ZeroAuthOpaque>::deserialize(
            &STANDARD.decode(reg.request()).unwrap(),
        )
        .unwrap();
        let start = ServerRegistration::<ZeroAuthOpaque>::start(&setup, req, email).unwrap();
        let resp = STANDARD.encode(serde_json::to_vec(&start.message).unwrap());
        let upload = reg.finish("hunter2hunter2", &resp).unwrap();
        let upload =
            RegistrationUpload::<ZeroAuthOpaque>::deserialize(&STANDARD.decode(upload).unwrap())
                .unwrap();
        let record = ServerRegistration::<ZeroAuthOpaque>::finish(upload);

        let login = Login::start("hunter2hunter2").unwrap();
        let creq = CredentialRequest::<ZeroAuthOpaque>::deserialize(
            &STANDARD.decode(login.request()).unwrap(),
        )
        .unwrap();
        let sstart = ServerLogin::start(
            &mut rng,
            &setup,
            Some(record),
            creq,
            email,
            ServerLoginParameters::default(),
        )
        .unwrap();
        let cresp = STANDARD.encode(serde_json::to_vec(&sstart.message).unwrap());
        let fin = login.finish("hunter2hunter2", &cresp).unwrap();
        let fin =
            CredentialFinalization::<ZeroAuthOpaque>::deserialize(&STANDARD.decode(fin).unwrap())
                .unwrap();
        sstart.state.finish(fin, Default::default()).unwrap();
    }

    #[test]
    fn wrong_password_fails_at_finish() {
        let mut rng = rand::rngs::OsRng;
        let setup = ServerSetup::<ZeroAuthOpaque>::new(&mut rng);
        let reg = Registration::start("right-password").unwrap();
        let req = RegistrationRequest::<ZeroAuthOpaque>::deserialize(
            &STANDARD.decode(reg.request()).unwrap(),
        )
        .unwrap();
        let start = ServerRegistration::<ZeroAuthOpaque>::start(&setup, req, b"a@b.c").unwrap();
        let resp = STANDARD.encode(serde_json::to_vec(&start.message).unwrap());
        let upload = reg.finish("right-password", &resp).unwrap();
        let upload =
            RegistrationUpload::<ZeroAuthOpaque>::deserialize(&STANDARD.decode(upload).unwrap())
                .unwrap();
        let record = ServerRegistration::<ZeroAuthOpaque>::finish(upload);

        let login = Login::start("wrong-password").unwrap();
        let creq = CredentialRequest::<ZeroAuthOpaque>::deserialize(
            &STANDARD.decode(login.request()).unwrap(),
        )
        .unwrap();
        let sstart = ServerLogin::start(
            &mut rng,
            &setup,
            Some(record),
            creq,
            b"a@b.c",
            ServerLoginParameters::default(),
        )
        .unwrap();
        let cresp = STANDARD.encode(serde_json::to_vec(&sstart.message).unwrap());
        assert!(login.finish("wrong-password", &cresp).is_err());
    }
}
