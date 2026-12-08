use serde_json::json;
use uuid::Uuid;
use zid_crypto::{
    canonicalize_identity_creation_message, derive_identity_signing_keypair,
    derive_machine_keypair, generate_neural_key, sign_as_identity, MachineKeyCapabilities,
    SignaturePurpose,
};

#[path = "../common/mod.rs"]
mod common;
use common::server::{send_request, setup_test_environment, TestServer};

/// Builds a signed POST /v1/identity body for a fresh Neural Key.
fn build_create_identity_request(
    identity_id: Uuid,
    machine_id: Uuid,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let neural_key = generate_neural_key()?;
    println!("✓ Generated Neural Key");

    let (identity_signing_public_key, identity_signing_key) =
        derive_identity_signing_keypair(&neural_key, &identity_id)?;
    println!(
        "✓ Derived Identity Signing Public Key ({} bytes)",
        identity_signing_public_key.len()
    );

    let machine_keypair = derive_machine_keypair(
        &neural_key,
        &identity_id,
        &machine_id,
        0, // epoch 0 for initial machine key
        MachineKeyCapabilities::AUTHENTICATE
            | MachineKeyCapabilities::SIGN
            | MachineKeyCapabilities::ENCRYPT,
    )?;
    let machine_public_key = machine_keypair.public_key().to_bytes();
    println!(
        "✓ Derived Machine Public Key ({} bytes)",
        machine_public_key.len()
    );

    // The server verifies the signature against the request's created_at, so
    // both must come from this single timestamp.
    let created_at = chrono::Utc::now().timestamp() as u64;
    let message = canonicalize_identity_creation_message(
        &identity_id,
        &identity_signing_public_key,
        &machine_id,
        &machine_public_key,
        created_at,
    );
    let signature = sign_as_identity(
        &identity_signing_key,
        SignaturePurpose::IdentityCreation,
        &message,
    )?;
    println!(
        "✓ Created Authorization Signature ({} bytes)\n",
        signature.len()
    );

    Ok(json!({
        "identity_id": identity_id,
        "identity_signing_public_key": hex::encode(&identity_signing_public_key),
        "authorization_signature": hex::encode(&signature),
        "machine_key": {
            "machine_id": machine_id,
            "public_key": hex::encode(&machine_public_key),
            "capabilities": ["AUTHENTICATE", "SIGN", "ENCRYPT"],
            "device_name": "Integration Test Device",
            "device_platform": "TEST"
        },
        "namespace_name": "Personal",
        "created_at": created_at
    }))
}

#[tokio::test]
#[ignore] // Run with: cargo test --test identity_creation -- --ignored
async fn test_identity_creation_flow() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== Zero-Auth Identity Creation Integration Test ===\n");

    setup_test_environment()?;
    println!("✓ Test environment configured");

    let identity_id = Uuid::new_v4();
    let machine_id = Uuid::new_v4();
    println!("✓ Generated IDs");
    println!("  Identity ID: {}", identity_id);
    println!("  Machine ID: {}\n", machine_id);

    let request = build_create_identity_request(identity_id, machine_id)?;

    println!("=== Starting Server ===");
    let server = TestServer::start().await?;
    server.wait_for_ready().await?;
    println!("✓ Server is ready\n");

    println!("=== Sending Request to Server ===");
    let response = send_request(reqwest::Method::POST, "/v1/identity", Some(&request)).await?;
    println!("✓ Success! Response:");
    println!("{}\n", serde_json::to_string_pretty(&response)?);

    assert_eq!(
        response["identity_id"].as_str(),
        Some(identity_id.to_string().as_str()),
        "Response should contain the created identity_id"
    );
    assert_eq!(
        response["machine_id"].as_str(),
        Some(machine_id.to_string().as_str()),
        "Response should contain the first machine_id"
    );

    println!("=== Shutting Down Server ===");
    server.stop()?;
    println!("\n=== Test Passed ===");

    Ok(())
}
