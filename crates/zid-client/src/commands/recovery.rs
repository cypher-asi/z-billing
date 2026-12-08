/*!
 * Identity recovery from Neural Shards, without a session.
 *
 * Decision: recovery must work when every device is lost, so it needs no
 * login. The user supplies 3-5 Neural Shards and the identity ID (it cannot be
 * derived from the Neural Key). The client rebuilds the identity key, creates
 * a fresh device root for this machine, and signs a recovery request (purpose
 * `zauth-identity-recovery`, timestamp + random nonce) over the new machine's
 * public key. The server keeps the identity ID, enrolls this machine and
 * revokes every other machine. This device then stores a new 2+3 shard split
 * and logs in with its passphrase only.
 */

use anyhow::{Context, Result};
use colored::*;
use std::io::{self, Write};
use std::path::Path;
use uuid::Uuid;
use zid_crypto::{
    derive_identity_signing_keypair, sign_recovery, MachineKeyCapabilities, RecoveryProof,
    ShamirShare,
};

use super::create_http_client;
use super::identity::split_and_store;
use crate::storage::{
    default_session_dir, derive_device_machine_keypair, device_machine_capabilities,
    neural_key_from_user_shards, prompt_new_passphrase, DeviceInfo,
};

/// What the user provides to recover onto this device.
pub struct RecoveryInput<'a> {
    pub identity_id: Uuid,
    pub shards: &'a [ShamirShare],
    pub device_name: &'a str,
    pub platform: &'a str,
}

/// The machine recovered onto this device.
pub struct RecoveredDevice {
    pub machine_id: Uuid,
    /// The 3 new user shards of this device's split.
    pub user_shards: Vec<ShamirShare>,
}

/// `recover` command: interactive wrapper around [`recover_device`].
pub async fn recover(
    server: &str,
    identity_id: Uuid,
    shards_hex: &[String],
    device_name: &str,
    platform: &str,
) -> Result<()> {
    println!("{}", "=== Identity Recovery ===".bold().cyan());
    let shards = parse_shards(shards_hex)?;
    println!("  Identity ID: {identity_id}");
    println!("  Neural Shards: {}", shards.len());
    println!();
    println!("{}", "Set a passphrase to protect this device".yellow());
    let passphrase = prompt_new_passphrase()?;

    let input = RecoveryInput {
        identity_id,
        shards: &shards,
        device_name,
        platform,
    };
    let recovered = recover_device(server, &default_session_dir(), &input, &passphrase).await?;

    println!("{}", "✓ Identity recovered onto this device".green().bold());
    println!("  Identity ID: {identity_id} (unchanged)");
    println!("  New Machine ID: {}", recovered.machine_id);
    println!(
        "{}",
        "  All other machines of this identity were revoked.".yellow()
    );
    display_user_shards(&recovered.user_shards)?;
    println!(
        "\n{}",
        "Run 'login' to sign in with your passphrase.".green()
    );
    Ok(())
}

/// Recover `input.identity_id` onto this device and store its credentials in
/// `dir`. Needs no session.
pub async fn recover_device(
    server: &str,
    dir: &Path,
    input: &RecoveryInput<'_>,
    passphrase: &str,
) -> Result<RecoveredDevice> {
    let neural_key = neural_key_from_user_shards(input.shards)?;
    let (identity_public_key, identity_key) =
        derive_identity_signing_keypair(&neural_key, &input.identity_id)
            .context("Failed to derive identity signing key")?;

    // This machine's key comes from its own fresh root, never the Neural Key.
    let machine_id = Uuid::new_v4();
    let device_root = zid_crypto::generate_neural_key()?;
    let machine_key = derive_device_machine_keypair(&device_root, &input.identity_id, &machine_id)?;
    let machine_public_key = machine_key.public_key().to_bytes();
    let capabilities = device_machine_capabilities();
    let proof = sign_recovery(
        &identity_key,
        &input.identity_id,
        &machine_id,
        &machine_public_key,
        capabilities,
    )?;

    let body = recovery_body(
        input,
        &machine_id,
        &machine_public_key,
        capabilities,
        &proof,
    );
    send_recovery_request(server, &body).await?;

    let device = DeviceInfo {
        identity_id: input.identity_id,
        machine_id,
        identity_signing_public_key: Some(hex::encode(&identity_public_key)),
        device_name: input.device_name.to_string(),
        device_platform: input.platform.to_string(),
    };
    let user_shards = split_and_store(dir, &neural_key, &device_root, &device, passphrase)?;
    Ok(RecoveredDevice {
        machine_id,
        user_shards,
    })
}

fn recovery_body(
    input: &RecoveryInput<'_>,
    machine_id: &Uuid,
    machine_public_key: &[u8],
    capabilities: MachineKeyCapabilities,
    proof: &RecoveryProof,
) -> serde_json::Value {
    serde_json::json!({
        "identity_id": input.identity_id,
        "machine_key": {
            "machine_id": machine_id,
            "public_key": hex::encode(machine_public_key),
            "capabilities": capabilities.to_string_vec(),
            "device_name": input.device_name,
            "device_platform": input.platform,
        },
        "timestamp": proof.timestamp,
        "nonce": hex::encode(proof.nonce),
        "signature": hex::encode(&proof.signature),
    })
}

async fn send_recovery_request(server: &str, body: &serde_json::Value) -> Result<()> {
    let response = create_http_client()?
        .post(format!("{server}/v1/identity/recovery"))
        .json(body)
        .send()
        .await
        .context("Failed to send recovery request")?;
    if !response.status().is_success() {
        let status = response.status();
        let error_text = response.text().await?;
        anyhow::bail!("Recovery failed {status}: {error_text}");
    }
    Ok(())
}

/// Parse 3 to 5 hex-encoded Neural Shards.
pub fn parse_shards(shards_hex: &[String]) -> Result<Vec<ShamirShare>> {
    if !(3..=5).contains(&shards_hex.len()) {
        anyhow::bail!("Need 3 to 5 Neural Shards, got {}", shards_hex.len());
    }
    shards_hex
        .iter()
        .enumerate()
        .map(|(i, hex_str)| {
            ShamirShare::from_hex(hex_str.trim())
                .map_err(|e| anyhow::anyhow!("Invalid Neural Shard {}: {:?}", i + 1, e))
        })
        .collect()
}

fn display_user_shards(shards: &[ShamirShare]) -> Result<()> {
    let border = "═".repeat(71);
    println!();
    println!("{}", format!("╔{border}╗").red().bold());
    println!(
        "{}",
        "  YOUR NEW NEURAL SHARDS (for this device's split)"
            .red()
            .bold()
    );
    println!(
        "{}",
        "  Login only requires your PASSPHRASE (no shard needed)."
            .white()
            .bold()
    );
    println!(
        "{}",
        "  Store these shards in separate secure locations for RECOVERY.".white()
    );
    println!(
        "{}",
        "  Your previous set still rebuilds the same Neural Key: keep or destroy it deliberately."
            .white()
    );
    println!("{}", format!("╠{border}╣").red());
    for (label, shard) in ["A", "B", "C"].iter().zip(shards) {
        println!(
            "  {}",
            format!("Shard {label}: {}", shard.to_hex().as_str()).bright_white()
        );
    }
    println!("{}", format!("╚{border}╝").red().bold());
    println!(
        "{}",
        "WARNING: These Neural Shards will NOT be shown again!"
            .red()
            .bold()
    );

    println!();
    print!(
        "{}",
        "Press Enter when you have saved your Neural Shards...".yellow()
    );
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    Ok(())
}
