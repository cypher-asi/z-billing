/*!
 * Machine enrollment: adding another machine to an identity.
 *
 * Decision: each new machine creates its own random device root and derives
 * its machine key from it; no machine key is ever derived from the identity's
 * Neural Key. Enrollment is authorized by the identity's signature over the
 * new machine's public key, made on a machine that can rebuild the identity
 * key. Afterwards the new machine logs in with its passphrase only.
 *
 * Flow:
 * 1. New machine: `request-enrollment --identity-id <id>` stores its encrypted
 *    device root (no Neural Shards) and writes a request token.
 * 2. Existing, logged-in machine: `enroll-machine --request <file|token>`
 *    rebuilds the identity key (passphrase + 1 shard, or 3 shards on a machine
 *    without stored shards), signs and enrolls.
 * 3. New machine: `login`.
 *
 * Both sides print the key fingerprint so the user can check they match.
 */

use anyhow::{Context, Result};
use colored::*;
use std::io::{self, Write};
use std::path::Path;
use uuid::Uuid;
use zid_crypto::{derive_identity_signing_keypair, IdentitySigningKey, MachineEnrollmentRequest};

use super::create_http_client;
use crate::storage::{
    credentials_path, default_session_dir, derive_device_machine_keypair,
    device_machine_capabilities, load_and_reconstruct_neural_key, load_credentials, load_session,
    neural_key_from_user_shards, prompt_neural_shard, prompt_new_passphrase, prompt_passphrase,
    save_device_credentials, DeviceInfo,
};
use crate::types::EnrollMachineResponse;

/// The new machine as it describes itself.
pub struct NewMachine<'a> {
    pub identity_id: Uuid,
    pub device_name: &'a str,
    pub platform: &'a str,
}

/// `request-enrollment` command, run on the new machine.
pub fn request_enrollment(machine: &NewMachine<'_>, out: &Path) -> Result<()> {
    println!("{}", "=== Request Enrollment ===".bold().cyan());
    println!("  Identity ID: {}", machine.identity_id);
    println!();
    println!("{}", "Set a passphrase to protect this machine".yellow());
    let passphrase = prompt_new_passphrase()?;

    let request = prepare_enrollment(&default_session_dir(), machine, &passphrase)?;
    let token = request.to_token()?;
    std::fs::write(out, format!("{token}\n"))
        .with_context(|| format!("Failed to write {}", out.display()))?;

    println!("{}", "✓ Machine key created and stored".green().bold());
    println!("  Machine ID: {}", request.machine_id);
    println!("  Fingerprint: {}", request.fingerprint().bold());
    println!("  Request written to: {}", out.display());
    println!(
        "\n{}",
        "On a machine already signed in to this identity, run:".yellow()
    );
    println!("  zid-client enroll-machine --request <file or token>");
    println!("Check that it shows the same fingerprint, then run 'login' here.");
    Ok(())
}

/// Create this machine's device root and machine key, store them under the
/// passphrase in `dir`, and return the request to hand to an enrolled machine.
///
/// Refuses to overwrite existing credentials.
pub fn prepare_enrollment(
    dir: &Path,
    machine: &NewMachine<'_>,
    passphrase: &str,
) -> Result<MachineEnrollmentRequest> {
    let path = credentials_path(dir);
    if path.exists() {
        anyhow::bail!(
            "{} already exists; this machine already holds credentials. \
             Move it away to enroll this machine again.",
            path.display()
        );
    }
    let machine_id = Uuid::new_v4();
    let device_root = zid_crypto::generate_neural_key()?;
    let keypair = derive_device_machine_keypair(&device_root, &machine.identity_id, &machine_id)?;
    let request = MachineEnrollmentRequest {
        identity_id: machine.identity_id,
        machine_id,
        machine_public_key: keypair.public_key().to_bytes(),
        capabilities: device_machine_capabilities().bits(),
        device_name: machine.device_name.to_string(),
        device_platform: machine.platform.to_string(),
    };
    request.validate()?;

    let device = DeviceInfo {
        identity_id: machine.identity_id,
        machine_id,
        identity_signing_public_key: None,
        device_name: machine.device_name.to_string(),
        device_platform: machine.platform.to_string(),
    };
    save_device_credentials(dir, &device_root, &device, passphrase)?;
    Ok(request)
}

/// `enroll-machine` command, run on a machine signed in to the identity.
pub async fn enroll_machine(server: &str, request_arg: &str) -> Result<()> {
    println!("{}", "=== Enrolling New Machine ===".bold().cyan());
    let dir = default_session_dir();
    let session = load_session(&dir)?;
    let request = read_request(request_arg)?;
    let identity_id = load_credentials(&dir)?.identity_id;
    if request.identity_id != identity_id {
        anyhow::bail!(
            "The request is for identity {}, but this machine belongs to {}",
            request.identity_id,
            identity_id
        );
    }

    println!("  Machine ID: {}", request.machine_id);
    println!(
        "  Device: {} ({})",
        request.device_name, request.device_platform
    );
    println!("  Fingerprint: {}", request.fingerprint().bold());
    if !confirm("Does the new machine show the same fingerprint? [y/N] ")? {
        anyhow::bail!("Enrollment cancelled");
    }

    let identity_key = prompt_identity_key(&dir)?;
    let response =
        enroll_requested_machine(server, &session.access_token, &request, &identity_key).await?;
    print_enrollment_success(&response, &request);
    Ok(())
}

/// A request given as a file path or as the token itself.
fn read_request(request_arg: &str) -> Result<MachineEnrollmentRequest> {
    let path = Path::new(request_arg);
    let token = if path.is_file() {
        std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read {}", path.display()))?
    } else {
        request_arg.to_string()
    };
    MachineEnrollmentRequest::from_token(&token).context("Invalid enrollment request")
}

fn confirm(prompt: &str) -> Result<bool> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

/// Rebuild the identity key interactively: passphrase + 1 shard on a machine
/// with stored shards, otherwise 3 shards.
fn prompt_identity_key(dir: &Path) -> Result<IdentitySigningKey> {
    let credentials = load_credentials(dir)?;
    let neural_key = if credentials.neural_shards.is_some() {
        println!("\n{}", "Rebuilding the identity key...".yellow());
        let passphrase = prompt_passphrase("Enter passphrase: ")?;
        let user_shard = prompt_neural_shard()?;
        load_and_reconstruct_neural_key(dir, &passphrase, user_shard)?.0
    } else {
        println!(
            "\n{}",
            "This machine stores no Neural Shards: enter 3 of your shards.".yellow()
        );
        let shards = (0..3)
            .map(|_| prompt_neural_shard())
            .collect::<Result<Vec<_>>>()?;
        neural_key_from_user_shards(&shards)?
    };
    let (_, identity_key) = derive_identity_signing_keypair(&neural_key, &credentials.identity_id)?;
    Ok(identity_key)
}

/// Sign `request` with the identity key and enroll it using this machine's
/// session.
pub async fn enroll_requested_machine(
    server: &str,
    access_token: &str,
    request: &MachineEnrollmentRequest,
    identity_key: &IdentitySigningKey,
) -> Result<EnrollMachineResponse> {
    let (signature, created_at) = request.authorize(identity_key)?;
    let body = serde_json::json!({
        "machine_id": request.machine_id,
        "namespace_id": request.identity_id,
        "public_key": hex::encode(&request.machine_public_key),
        "capabilities": request.machine_capabilities()?.to_string_vec(),
        "device_name": request.device_name,
        "device_platform": request.device_platform,
        "authorization_signature": hex::encode(signature),
        "created_at": created_at,
    });

    let response = create_http_client()?
        .post(format!("{server}/v1/machines/enroll"))
        .bearer_auth(access_token)
        .json(&body)
        .send()
        .await
        .context("Failed to send enrollment request")?;
    if !response.status().is_success() {
        let status = response.status();
        let error_text = response.text().await?;
        anyhow::bail!("Enrollment failed {status}: {error_text}");
    }
    Ok(response.json().await?)
}

fn print_enrollment_success(response: &EnrollMachineResponse, request: &MachineEnrollmentRequest) {
    println!("{}", "✓ Machine enrolled successfully!".green().bold());
    println!("  Machine ID: {}", response.machine_id);
    println!("  Namespace ID: {}", response.namespace_id);
    println!("  Enrolled At: {}", response.enrolled_at);
    println!(
        "  Device: {} ({})",
        request.device_name, request.device_platform
    );
    println!(
        "\n{}",
        "The new machine can now log in with its passphrase ('login').".green()
    );
}
