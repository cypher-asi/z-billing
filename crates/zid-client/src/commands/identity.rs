/*!
 * Identity creation command
 */

use anyhow::{Context, Result};
use colored::*;
use std::io::{self, Write};
use uuid::Uuid;
use zid_crypto::{
    canonicalize_identity_creation_message, derive_identity_signing_keypair, sign_as_identity,
    IdentitySigningKey, MachineKeyPair, NeuralKey, ShamirShare, SignaturePurpose,
};

use super::create_http_client;
use crate::storage::{
    derive_device_machine_keypair, prompt_new_passphrase, save_credentials_with_shards,
};
use crate::types::CreateIdentityResponse;

/// The new identity's first machine, as sent to the server.
struct FirstMachine<'a> {
    machine_id: Uuid,
    keypair: &'a MachineKeyPair,
    device_name: &'a str,
    platform: &'a str,
}

pub async fn create_identity(server: &str, device_name: &str, platform: &str) -> Result<()> {
    println!("{}", "=== Creating New Identity ===".bold().cyan());

    // Identity key from the Neural Key; machine key from this device's own root
    let neural_key = generate_neural_key()?;
    let (identity_id, machine_id) = generate_ids();
    let (identity_signing_public_key, identity_signing_keypair) =
        derive_identity_signing_keypair(&neural_key, &identity_id)?;

    let device_root = zid_crypto::generate_neural_key()?;
    let machine_keypair = create_machine_keypair(&device_root, &identity_id, &machine_id)?;
    let machine = FirstMachine {
        machine_id,
        keypair: &machine_keypair,
        device_name,
        platform,
    };
    let created_at = chrono::Utc::now().timestamp() as u64;
    let signature = create_authorization_signature(
        &identity_id,
        &identity_signing_public_key,
        &machine,
        &identity_signing_keypair,
        created_at,
    )?;

    let response = send_creation_request(
        server,
        &identity_id,
        &identity_signing_public_key,
        &machine,
        &signature,
        created_at,
    )
    .await?;

    print_success(&response);

    println!(
        "\n{}",
        "Step 6: Securing your Neural Key with Neural Shards..."
            .yellow()
            .bold()
    );

    // Compute commitment before splitting (for verification during reconstruction)
    let neural_key_commitment = zid_crypto::blake3_hash(neural_key.as_bytes());

    // Split neural key into 5 shards (threshold=3, total=5)
    let shards: Vec<ShamirShare> = zid_crypto::shamir_split(neural_key.as_bytes(), 5, 3)
        .map_err(|e| anyhow::anyhow!("Failed to split Neural Key: {:?}", e))?;

    println!();
    let passphrase = prompt_new_passphrase()?;

    // Save 2 shards + device root encrypted, get back 3 user shards
    let user_shards = save_credentials_with_shards(
        shards,
        &neural_key_commitment,
        &device_root,
        identity_id,
        machine_id,
        &hex::encode(&identity_signing_public_key),
        device_name,
        platform,
        &passphrase,
    )?;

    // Display user shards with warnings
    display_user_shards(&user_shards)?;

    // Final confirmation
    println!(
        "\n{}",
        "✓ Credentials saved (2 Neural Shards encrypted on device)".green()
    );
    println!(
        "{}",
        "✓ Your Neural Key was NEVER written to disk".green().bold()
    );

    Ok(())
}

fn generate_neural_key() -> Result<NeuralKey> {
    println!("\n{}", "Step 1: Generating Neural Key...".yellow());
    let neural_key = zid_crypto::generate_neural_key()?;
    println!("{}", "✓ Neural Key generated (in memory only)".green());
    Ok(neural_key)
}

fn generate_ids() -> (Uuid, Uuid) {
    println!("\n{}", "Step 2: Generating IDs...".yellow());
    let identity_id = Uuid::new_v4();
    let machine_id = Uuid::new_v4();
    println!("  Identity ID: {}", identity_id);
    println!("  Machine ID: {}", machine_id);
    (identity_id, machine_id)
}

fn create_machine_keypair(
    device_root: &NeuralKey,
    identity_id: &Uuid,
    machine_id: &Uuid,
) -> Result<MachineKeyPair> {
    println!("\n{}", "Step 3: Deriving machine keypair...".yellow());
    let keypair = derive_device_machine_keypair(device_root, identity_id, machine_id)?;
    println!(
        "  Machine Public Key: {} bytes",
        keypair.public_key().to_bytes().len()
    );
    Ok(keypair)
}

fn create_authorization_signature(
    identity_id: &Uuid,
    identity_signing_public_key: &[u8],
    machine: &FirstMachine<'_>,
    identity_signing_keypair: &IdentitySigningKey,
    created_at: u64,
) -> Result<Vec<u8>> {
    println!(
        "\n{}",
        "Step 4: Creating authorization signature...".yellow()
    );
    let message = canonicalize_identity_creation_message(
        identity_id,
        identity_signing_public_key,
        &machine.machine_id,
        &machine.keypair.public_key().to_bytes(),
        created_at,
    );
    let signature = sign_as_identity(
        identity_signing_keypair,
        SignaturePurpose::IdentityCreation,
        &message,
    )?;
    println!("{}", "✓ Signature created".green());
    Ok(signature)
}

async fn send_creation_request(
    server: &str,
    identity_id: &Uuid,
    identity_signing_public_key: &[u8],
    machine: &FirstMachine<'_>,
    signature: &[u8],
    created_at: u64,
) -> Result<CreateIdentityResponse> {
    println!("\n{}", "Step 5: Sending creation request...".yellow());

    let machine_key = serde_json::json!({
        "machine_id": machine.machine_id,
        "public_key": hex::encode(machine.keypair.public_key().to_bytes()),
        "capabilities": ["AUTHENTICATE", "SIGN", "ENCRYPT"],
        "device_name": machine.device_name,
        "device_platform": machine.platform,
    });
    let request = serde_json::json!({
        "identity_id": identity_id,
        "identity_signing_public_key": hex::encode(identity_signing_public_key),
        "authorization_signature": hex::encode(signature),
        "machine_key": machine_key,
        "namespace_name": "Personal",
        "created_at": created_at
    });

    let client = create_http_client()?;
    let response = client
        .post(format!("{}/v1/identity", server))
        .json(&request)
        .send()
        .await
        .context("Failed to send request to server")?;

    handle_response(response).await
}

async fn handle_response(response: reqwest::Response) -> Result<CreateIdentityResponse> {
    if !response.status().is_success() {
        let status = response.status();
        let error_text = response.text().await?;
        anyhow::bail!("Server returned error {}: {}", status, error_text);
    }
    Ok(response.json().await?)
}

fn print_success(result: &CreateIdentityResponse) {
    println!("{}", "✓ Identity created successfully!".green().bold());
    println!("\n{}", "Server Response:".bold());
    println!("  Identity ID: {}", result.identity_id);
    println!("  Machine ID: {}", result.machine_id);
    println!("  Namespace ID: {}", result.namespace_id);
    println!("  Key Scheme: ML-DSA-87 + ML-KEM-1024");
    println!("  Created At: {}", result.created_at);
}

fn display_user_shards(shards: &[ShamirShare]) -> Result<()> {
    println!();
    println!(
        "{}",
        "╔═══════════════════════════════════════════════════════════════════════╗"
            .red()
            .bold()
    );
    println!(
        "{}",
        "║                       YOUR NEURAL SHARDS                              ║"
            .red()
            .bold()
    );
    println!(
        "{}",
        "║                                                                       ║"
            .red()
    );
    println!(
        "{}",
        "║  Login only requires your PASSPHRASE (no shard needed).               ║"
            .white()
            .bold()
    );
    println!(
        "{}",
        "║  Store these shards in separate secure locations for RECOVERY.        ║"
            .white()
    );
    println!(
        "{}",
        "║  Any 3 shards can recover your identity if you lose this device.      ║"
            .white()
    );
    println!(
        "{}",
        "╠═══════════════════════════════════════════════════════════════════════╣"
            .red()
    );
    println!(
        "{}",
        "║                                                                       ║"
            .red()
    );

    // Display each shard
    println!(
        "{}  {}",
        "║".red(),
        format!("Shard A: {}", shards[0].to_hex().as_str()).bright_white()
    );
    println!(
        "{}",
        "║                                                                       ║"
            .red()
    );
    println!(
        "{}  {}",
        "║".red(),
        format!("Shard B: {}", shards[1].to_hex().as_str()).bright_white()
    );
    println!(
        "{}",
        "║                                                                       ║"
            .red()
    );
    println!(
        "{}  {}",
        "║".red(),
        format!("Shard C: {}", shards[2].to_hex().as_str()).bright_white()
    );
    println!(
        "{}",
        "║                                                                       ║"
            .red()
    );
    println!(
        "{}",
        "╠═══════════════════════════════════════════════════════════════════════╣"
            .red()
    );
    println!(
        "{}",
        "║  WARNING: These Neural Shards will NOT be shown again!                ║"
            .red()
            .bold()
    );
    println!(
        "{}",
        "║  WARNING: If you lose all 3 shards AND this device, recovery is       ║"
            .red()
            .bold()
    );
    println!(
        "{}",
        "║           IMPOSSIBLE.                                                 ║"
            .red()
            .bold()
    );
    println!(
        "{}",
        "╚═══════════════════════════════════════════════════════════════════════╝"
            .red()
            .bold()
    );

    // Wait for user acknowledgment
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
