/*!
 * Service identities: a zauth identity that belongs to a service (such as
 * aura-gateway), not a person, and signs in only for another service's
 * audience (such as zpay's `z-billing`).
 *
 * `create-service-identity` creates the identity with one machine key and
 * writes the service's credential; `service-token` signs in with that
 * credential and prints the token, as the service itself does.
 *
 * The credential is three settings, written as an env file:
 * `ZAUTH_IDENTITY_ID`, `ZAUTH_MACHINE_ID` and the secret `ZAUTH_MACHINE_KEY`,
 * the machine's 32-byte zid key seed (64 hex digits). The machine key
 * (ML-DSA-87 + ML-KEM-1024, epoch 0) is derived from the seed at every
 * sign-in with `zid::derive_machine_keypair(NeuralKey::from_bytes(seed),
 * identity, machine, 0, capabilities)`; capabilities do not change the key
 * bytes, only which operations the in-memory pair allows (signing needs
 * SIGN). The seed is the only secret and only the service holds it. The identity's Neural Key is used once to
 * authorize the creation and then dropped: nothing can enroll more machines
 * on the identity, and rotation means a new service identity.
 */

use anyhow::{bail, Context, Result};
use base64::Engine;
use std::io::Write;
use std::path::Path;
use uuid::Uuid;
use zeroize::Zeroizing;
use zid_crypto::{
    canonicalize_challenge, canonicalize_identity_creation_message,
    derive_identity_signing_keypair, derive_machine_keypair, sign_as_identity, sign_as_machine,
    MachineKeyCapabilities, MachineKeyPair, NeuralKey, SignaturePurpose,
};

use super::create_http_client;
use crate::types::CreateIdentityResponse;

/// The service's identity id (not secret).
pub const IDENTITY_ENV: &str = "ZAUTH_IDENTITY_ID";
/// Its machine id (not secret).
pub const MACHINE_ENV: &str = "ZAUTH_MACHINE_ID";
/// Its machine key seed, 64 hex digits (secret).
pub const KEY_ENV: &str = "ZAUTH_MACHINE_KEY";

/// A service machine signs in and signs its challenges, nothing else.
pub const SERVICE_CAPABILITIES: MachineKeyCapabilities =
    MachineKeyCapabilities::AUTHENTICATE.union(MachineKeyCapabilities::SIGN);

/// The secret a service signs in with.
pub struct ServiceCredential {
    pub identity_id: Uuid,
    pub machine_id: Uuid,
    device_root: NeuralKey,
}

impl ServiceCredential {
    /// The env file form: one `NAME=value` line per setting.
    pub fn encode(&self) -> Zeroizing<String> {
        Zeroizing::new(format!(
            "{IDENTITY_ENV}={}\n{MACHINE_ENV}={}\n{KEY_ENV}={}\n",
            self.identity_id,
            self.machine_id,
            hex::encode(self.device_root.as_bytes())
        ))
    }

    /// Parse the env file form: `NAME=value` lines (blank lines and `#`
    /// comments ignored); all three settings are required, nothing else is
    /// allowed.
    pub fn parse(raw: &str) -> Result<Self> {
        let (mut identity, mut machine, mut key) = (None, None, None);
        for line in raw.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (name, value) = line
                .split_once('=')
                .context("service credential: expected NAME=value lines")?;
            let slot = match name.trim() {
                IDENTITY_ENV => &mut identity,
                MACHINE_ENV => &mut machine,
                KEY_ENV => &mut key,
                other => bail!("service credential: unknown setting {other}"),
            };
            if slot.replace(value.trim()).is_some() {
                bail!("service credential: {} is set twice", name.trim());
            }
        }
        let missing = |name: &str| anyhow::anyhow!("service credential: {name} is missing");
        Self::from_parts(
            identity.ok_or_else(|| missing(IDENTITY_ENV))?,
            machine.ok_or_else(|| missing(MACHINE_ENV))?,
            key.ok_or_else(|| missing(KEY_ENV))?,
        )
    }

    /// Build from the three settings' values.
    pub fn from_parts(identity: &str, machine: &str, key_hex: &str) -> Result<Self> {
        let identity_id = Uuid::parse_str(identity.trim())
            .with_context(|| format!("{IDENTITY_ENV}: not a UUID"))?;
        let machine_id = Uuid::parse_str(machine.trim())
            .with_context(|| format!("{MACHINE_ENV}: not a UUID"))?;
        let mut seed = Zeroizing::new([0u8; 32]);
        hex::decode_to_slice(key_hex.trim(), seed.as_mut())
            .map_err(|_| anyhow::anyhow!("{KEY_ENV} must be 64 hex digits (a 32-byte seed)"))?;
        Ok(Self {
            identity_id,
            machine_id,
            device_root: NeuralKey::from_bytes(&seed),
        })
    }

    /// The machine key this credential signs with.
    pub fn machine_keypair(&self) -> Result<MachineKeyPair> {
        Ok(derive_machine_keypair(
            &self.device_root,
            &self.identity_id,
            &self.machine_id,
            0,
            SERVICE_CAPABILITIES,
        )?)
    }
}

/// Whether `name` is a service name: `[a-z0-9-]`, 1 to 64 characters.
fn check_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !valid {
        bail!("service name {name:?} must be 1 to 64 of [a-z0-9-]");
    }
    Ok(())
}

/// Create a service identity named `name` with id `identity_id` and one
/// machine key; returns the server's answer and the service's credential.
pub async fn register_service_identity(
    server: &str,
    name: &str,
    identity_id: Uuid,
) -> Result<(CreateIdentityResponse, ServiceCredential)> {
    check_name(name)?;
    let machine_id = Uuid::new_v4();
    let credential = ServiceCredential {
        identity_id,
        machine_id,
        device_root: zid_crypto::generate_neural_key()?,
    };
    let machine_public_key = credential.machine_keypair()?.public_key().to_bytes();

    // Authorize the creation with a one-time identity key, then drop it.
    let created_at = chrono::Utc::now().timestamp() as u64;
    let signature;
    let identity_signing_public_key;
    {
        let neural_key = zid_crypto::generate_neural_key()?;
        let (public_key, identity_key) =
            derive_identity_signing_keypair(&neural_key, &identity_id)?;
        let message = canonicalize_identity_creation_message(
            &identity_id,
            &public_key,
            &machine_id,
            &machine_public_key,
            created_at,
        );
        signature = sign_as_identity(&identity_key, SignaturePurpose::IdentityCreation, &message)?;
        identity_signing_public_key = public_key;
    }

    let request = serde_json::json!({
        "identity_id": identity_id,
        "identity_signing_public_key": hex::encode(&identity_signing_public_key),
        "authorization_signature": hex::encode(signature),
        "machine_key": {
            "machine_id": machine_id,
            "public_key": hex::encode(&machine_public_key),
            "capabilities": SERVICE_CAPABILITIES.to_string_vec(),
            "device_name": name,
            "device_platform": "service",
        },
        "namespace_name": name,
        "created_at": created_at,
    });
    let response = create_http_client()?
        .post(format!("{server}/v1/identity"))
        .json(&request)
        .send()
        .await
        .context("Failed to send the identity creation request")?;
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        bail!("Identity creation failed {status}: {text}");
    }
    Ok((response.json().await?, credential))
}

/// `create-service-identity`: create the identity, write the credential to
/// `out` (a new file, mode 0600), and print what the operator sets next.
pub async fn create_service_identity(
    server: &str,
    name: &str,
    audience: &str,
    out: &Path,
) -> Result<()> {
    check_name(name)?;
    if out.exists() {
        bail!("{} already exists; choose a new file", out.display());
    }
    let (created, credential) = register_service_identity(server, name, Uuid::new_v4()).await?;
    write_secret_file(out, credential.encode().as_bytes())?;

    let entry = serde_json::json!([{
        "client_id": name,
        "identity_id": created.identity_id,
        "audience": audience,
    }]);
    println!("Service identity created on {server}");
    println!("  identity_id: {}", created.identity_id);
    println!("  machine_id:  {}", created.machine_id);
    println!(
        "  credential:  {} (secret; give it only to {name})",
        out.display()
    );
    println!();
    println!("Next:");
    println!("  1. zauth: set SERVICE_CLIENTS (merge with any existing entries) and redeploy:");
    println!("     SERVICE_CLIENTS='{entry}'");
    println!(
        "  2. {name}: set {IDENTITY_ENV}, {MACHINE_ENV} and {KEY_ENV} (secret) from the file, then delete it."
    );
    println!(
        "  3. The service it calls: allow identity {}.",
        created.identity_id
    );
    println!("  Check with: zid-client --server {server} service-token --audience {audience} --credential-file {}", out.display());
    Ok(())
}

/// Create `path` (it must not exist) readable by its owner only.
fn write_secret_file(path: &Path, contents: &[u8]) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("Failed to create {}", path.display()))?;
    file.write_all(contents)?;
    file.write_all(b"\n")?;
    Ok(())
}

/// Read a credential from the env file `file`, else from the environment
/// (`ZAUTH_IDENTITY_ID`, `ZAUTH_MACHINE_ID`, `ZAUTH_MACHINE_KEY`).
pub fn load_credential(file: Option<&Path>) -> Result<ServiceCredential> {
    if let Some(path) = file {
        let raw = Zeroizing::new(
            std::fs::read_to_string(path)
                .with_context(|| format!("Failed to read {}", path.display()))?,
        );
        return ServiceCredential::parse(&raw);
    }
    let var = |name: &str| {
        std::env::var(name)
            .map(Zeroizing::new)
            .with_context(|| format!("{name} is not set (or pass --credential-file)"))
    };
    ServiceCredential::from_parts(&var(IDENTITY_ENV)?, &var(MACHINE_ENV)?, &var(KEY_ENV)?)
}

/// Sign in with `credential` for `audience`: `GET /v1/auth/challenge`,
/// sign it with the machine key, `POST /v1/auth/login/machine` with
/// `audience`. Returns zauth's answer: `access_token`, `refresh_token`,
/// `session_id`, `machine_id`, `expires_at`.
pub async fn sign_in(
    server: &str,
    credential: &ServiceCredential,
    audience: &str,
) -> Result<serde_json::Value> {
    let http = create_http_client()?;
    let response = http
        .get(format!("{server}/v1/auth/challenge"))
        .query(&[("machine_id", credential.machine_id.to_string())])
        .send()
        .await
        .context("Failed to get a challenge")?;
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        bail!("Challenge failed {status}: {text}");
    }
    let challenge: serde_json::Value = response.json().await?;
    let encoded = challenge["challenge"]
        .as_str()
        .context("challenge missing from the answer")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .context("challenge is not base64")?;
    let parsed: zid_crypto::Challenge =
        serde_json::from_slice(&bytes).context("challenge is not a zid challenge")?;
    let signature = sign_as_machine(
        &credential.machine_keypair()?,
        SignaturePurpose::MachineChallenge,
        &canonicalize_challenge(&parsed),
    )?;

    let login = serde_json::json!({
        "challenge_id": challenge["challenge_id"],
        "machine_id": credential.machine_id,
        "signature": hex::encode(signature),
        "audience": audience,
    });
    let response = http
        .post(format!("{server}/v1/auth/login/machine"))
        .json(&login)
        .send()
        .await
        .context("Failed to sign in")?;
    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        bail!("Sign-in failed {status}: {text}");
    }
    Ok(response.json().await?)
}

/// `service-token`: sign in and print the access token, its session and
/// expiry as JSON (never the refresh token).
pub async fn service_token(server: &str, file: Option<&Path>, audience: &str) -> Result<()> {
    let credential = load_credential(file)?;
    let session = sign_in(server, &credential, audience).await?;
    let printed = serde_json::json!({
        "access_token": session["access_token"],
        "token_type": "Bearer",
        "session_id": session["session_id"],
        "expires_at": session["expires_at"],
        "identity_id": credential.identity_id,
    });
    println!("{}", serde_json::to_string_pretty(&printed)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zid_server::service_clients::{ServiceClient, ServiceClients};

    fn sample() -> ServiceCredential {
        ServiceCredential {
            identity_id: Uuid::new_v4(),
            machine_id: Uuid::new_v4(),
            device_root: NeuralKey::from_bytes(&[7u8; 32]),
        }
    }

    #[test]
    fn credential_round_trips_and_derives_the_same_key() {
        let credential = sample();
        let encoded = credential.encode();
        assert!(encoded.starts_with("ZAUTH_IDENTITY_ID="));
        assert!(encoded.contains(&format!("ZAUTH_MACHINE_KEY={}", "07".repeat(32))));
        let parsed =
            ServiceCredential::parse(&format!("# aura-gateway\n\n{}", encoded.as_str())).unwrap();
        assert_eq!(parsed.identity_id, credential.identity_id);
        assert_eq!(parsed.machine_id, credential.machine_id);
        assert_eq!(
            parsed.machine_keypair().unwrap().public_key().to_bytes(),
            credential
                .machine_keypair()
                .unwrap()
                .public_key()
                .to_bytes()
        );
    }

    #[test]
    fn malformed_credentials_are_refused() {
        let good = sample().encode();
        let lines: Vec<&str> = good.lines().collect();
        let key = "07".repeat(32);
        let cases = [
            String::new(),
            format!("{}\n{}", lines[0], lines[1]),
            format!("{}\nZAUTH_OTHER=1", good.as_str()),
            format!("{}\n{}", good.as_str(), lines[0]),
            good.replace(lines[0], "ZAUTH_IDENTITY_ID=not-a-uuid"),
            good.replace(&key, &key[..62]),
            good.replace(&key, &format!("{key}00")),
            good.replace(&key, &format!("{}zz", &key[..62])),
            good.replace(lines[1], "ZAUTH_MACHINE_ID"),
        ];
        for raw in cases {
            assert!(ServiceCredential::parse(&raw).is_err(), "{raw}");
        }
    }

    /// aura-gateway derives the key with capabilities SIGN only; the key
    /// bytes are the same as with AUTHENTICATE | SIGN.
    #[test]
    fn capabilities_do_not_change_the_machine_key() {
        let credential = sample();
        let sign_only = derive_machine_keypair(
            &NeuralKey::from_bytes(&[7u8; 32]),
            &credential.identity_id,
            &credential.machine_id,
            0,
            MachineKeyCapabilities::SIGN,
        )
        .unwrap();
        assert_eq!(
            sign_only.public_key().to_bytes(),
            credential
                .machine_keypair()
                .unwrap()
                .public_key()
                .to_bytes()
        );
    }

    #[test]
    fn service_names_are_checked() {
        assert!(check_name("aura-gateway").is_ok());
        for bad in ["", "Aura", "aura gateway", "aura_gateway", &"a".repeat(65)] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_secret_file_is_new_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aura-gateway.credential");
        write_secret_file(&path, b"secret").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "secret\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(
            write_secret_file(&path, b"other").is_err(),
            "never overwritten"
        );
    }

    /// The whole operator flow against an in-process server: create the
    /// identity, register it in SERVICE_CLIENTS, sign in with the credential.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_created_service_identity_signs_in_for_its_audience() {
        let identity_id = Uuid::new_v4();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut config = zid_server::embedded_config(
            address,
            [7u8; 32],
            zid_server::config::StorageConfig::Memory,
        );
        config.service_clients = ServiceClients::new(
            vec![ServiceClient {
                client_id: "aura-gateway".to_string(),
                identity_id,
                audience: "z-billing".to_string(),
                disabled: false,
            }],
            "zero-vault",
        )
        .unwrap();
        tokio::spawn(zid_server::serve(listener, config));
        let server = format!("http://{address}");

        let (created, credential) = register_service_identity(&server, "aura-gateway", identity_id)
            .await
            .unwrap();
        assert_eq!(created.identity_id, identity_id);
        let reloaded = ServiceCredential::parse(&credential.encode()).unwrap();

        let session = sign_in(&server, &reloaded, "z-billing").await.unwrap();
        let token = session["access_token"].as_str().unwrap();
        let payload = token.split('.').nth(1).unwrap();
        let claims: serde_json::Value = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(payload)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(claims["aud"], serde_json::json!(["z-billing"]));
        assert_eq!(claims["sub"], identity_id.to_string());

        let refused = sign_in(&server, &reloaded, "zero-vault").await;
        assert!(refused.is_err(), "no zauth session for a service");
    }
}
