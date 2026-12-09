//! Namespace management integration tests.
//!
//! These tests verify the full namespace lifecycle including:
//! - Namespace creation
//! - Member management (add, update, remove)
//! - Role-based permissions
//! - Namespace deactivation and deletion

use base64::prelude::*;
use serde_json::json;
use uuid::Uuid;
use zid_crypto::{
    canonicalize_challenge, canonicalize_identity_creation_message,
    derive_identity_signing_keypair, derive_machine_keypair, generate_neural_key, sign_as_identity,
    sign_as_machine, Challenge, MachineKeyCapabilities, MachineKeyPair, SignaturePurpose,
};

#[path = "../common/mod.rs"]
mod common;
use common::server::{send_request, setup_test_environment, TestServer};

/// Helper to create an identity and return (identity_id, access_token)
async fn create_identity_and_login() -> Result<(Uuid, String), Box<dyn std::error::Error>> {
    let identity_id = Uuid::new_v4();
    let machine_id = Uuid::new_v4();

    let (request, machine_keypair) = build_create_identity_request(identity_id, machine_id)?;
    send_request(reqwest::Method::POST, "/v1/identity", Some(&request)).await?;

    let access_token = login_with_machine_key(machine_id, &machine_keypair).await?;
    Ok((identity_id, access_token))
}

/// Helper to build a signed POST /v1/identity body; also returns the machine key pair
fn build_create_identity_request(
    identity_id: Uuid,
    machine_id: Uuid,
) -> Result<(serde_json::Value, MachineKeyPair), Box<dyn std::error::Error>> {
    let neural_key = generate_neural_key()?;
    let (identity_signing_public_key, identity_signing_key) =
        derive_identity_signing_keypair(&neural_key, &identity_id)?;

    // SIGN is required to answer machine login challenges.
    let machine_keypair = derive_machine_keypair(
        &neural_key,
        &identity_id,
        &machine_id,
        0,
        MachineKeyCapabilities::AUTHENTICATE
            | MachineKeyCapabilities::SIGN
            | MachineKeyCapabilities::ENCRYPT,
    )?;
    let machine_public_key = machine_keypair.public_key().to_bytes();

    // One timestamp for both the signed message and the request's created_at.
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

    let request = json!({
        "identity_id": identity_id,
        "identity_signing_public_key": hex::encode(&identity_signing_public_key),
        "authorization_signature": hex::encode(&signature),
        "machine_key": {
            "machine_id": machine_id,
            "public_key": hex::encode(&machine_public_key),
            "capabilities": ["AUTHENTICATE", "SIGN", "ENCRYPT"],
            "device_name": "Test Device",
            "device_platform": "TEST"
        },
        "namespace_name": "Personal",
        "created_at": created_at
    });
    Ok((request, machine_keypair))
}

/// Helper to log in with a machine key and return the access token
async fn login_with_machine_key(
    machine_id: Uuid,
    machine_keypair: &MachineKeyPair,
) -> Result<String, Box<dyn std::error::Error>> {
    let path = format!("/v1/auth/challenge?machine_id={}", machine_id);
    let challenge_response = send_request(reqwest::Method::GET, &path, None).await?;
    let challenge_id = challenge_response["challenge_id"]
        .as_str()
        .ok_or("challenge response missing challenge_id")?;
    let encoded_challenge = challenge_response["challenge"]
        .as_str()
        .ok_or("challenge response missing challenge")?;

    // The server sends the challenge as base64-encoded JSON; the machine signs
    // its canonical binary form.
    let challenge: Challenge = serde_json::from_slice(&BASE64_STANDARD.decode(encoded_challenge)?)?;
    let signature = sign_as_machine(
        machine_keypair,
        SignaturePurpose::MachineChallenge,
        &canonicalize_challenge(&challenge),
    )?;

    let login_request = json!({
        "challenge_id": challenge_id,
        "machine_id": machine_id,
        "signature": hex::encode(&signature)
    });
    let login_response = send_request(
        reqwest::Method::POST,
        "/v1/auth/login/machine",
        Some(&login_request),
    )
    .await?;

    let access_token = login_response["access_token"]
        .as_str()
        .ok_or("login response missing access_token")?;
    Ok(access_token.to_string())
}

/// Helper to send authenticated request
async fn send_authenticated_request(
    method: reqwest::Method,
    path: &str,
    body: Option<&serde_json::Value>,
    token: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let client = reqwest::Client::new();
    let url = format!("http://127.0.0.1:9999{}", path);

    let mut request = client
        .request(method, &url)
        .header("Authorization", format!("Bearer {}", token));

    if let Some(json) = body {
        request = request.json(json);
    }

    let response = request.send().await?;
    let status = response.status();
    let body = response.json::<serde_json::Value>().await?;

    if !status.is_success() {
        return Err(format!("Server returned error {}: {}", status, body).into());
    }

    Ok(body)
}

/// Create a namespace; its ID is chosen by the server.
async fn create_namespace(token: &str, name: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
    let response = send_authenticated_request(
        reqwest::Method::POST,
        "/v1/namespaces",
        Some(&json!({ "name": name })),
        token,
    )
    .await?;
    let id = response["namespace_id"].as_str().ok_or("no namespace_id")?;
    Ok(Uuid::parse_str(id)?)
}

/// Invite `member_id` as `role` and accept the invite with its own token;
/// returns the membership.
async fn invite_and_accept(
    owner_token: &str,
    namespace_id: Uuid,
    member_id: Uuid,
    member_token: &str,
    role: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let invite = send_authenticated_request(
        reqwest::Method::POST,
        &format!("/v1/namespaces/{}/members", namespace_id),
        Some(&json!({ "identity_id": member_id, "role": role })),
        owner_token,
    )
    .await?;
    assert_eq!(
        invite["identity_id"].as_str(),
        Some(member_id.to_string().as_str())
    );
    send_authenticated_request(
        reqwest::Method::POST,
        &format!("/v1/namespaces/{}/invites/accept", namespace_id),
        None,
        member_token,
    )
    .await
}

#[tokio::test]
#[ignore] // Run with: cargo test --test namespace_management -- --ignored
async fn test_namespace_creation_flow() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== Namespace Creation Flow Test ===\n");

    setup_test_environment()?;
    let server = TestServer::start().await?;
    server.wait_for_ready().await?;
    println!("✓ Server is ready\n");

    // Create an identity
    let (identity_id, token) = create_identity_and_login().await?;
    println!("✓ Created identity: {}", identity_id);

    // Create a new namespace; the server picks its ID
    let create_request = json!({ "name": "Test Namespace" });

    let response = send_authenticated_request(
        reqwest::Method::POST,
        "/v1/namespaces",
        Some(&create_request),
        &token,
    )
    .await?;

    println!("✓ Created namespace:");
    println!("{}\n", serde_json::to_string_pretty(&response)?);

    assert_ne!(
        response["namespace_id"].as_str().unwrap(),
        identity_id.to_string()
    );
    assert_eq!(response["name"].as_str().unwrap(), "Test Namespace");
    assert_eq!(
        response["owner_identity_id"].as_str().unwrap(),
        identity_id.to_string()
    );
    assert!(response["active"].as_bool().unwrap());

    // Verify the namespace appears in list
    let list_response =
        send_authenticated_request(reqwest::Method::GET, "/v1/namespaces", None, &token).await?;

    let namespaces = list_response["namespaces"].as_array().unwrap();
    assert!(namespaces.len() >= 2); // Personal namespace + created namespace

    println!("✓ Namespace appears in list (total: {})", namespaces.len());

    server.stop()?;
    println!("\n=== Test Passed ===");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn test_add_and_remove_member_flow() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== Add and Remove Member Flow Test ===\n");

    setup_test_environment()?;
    let server = TestServer::start().await?;
    server.wait_for_ready().await?;

    // Create owner
    let (owner_id, owner_token) = create_identity_and_login().await?;
    println!("✓ Created owner: {}", owner_id);

    // Create member
    let (member_id, member_token) = create_identity_and_login().await?;
    println!("✓ Created member: {}", member_id);

    let namespace_id = create_namespace(&owner_token, "Team Namespace").await?;
    println!("✓ Created namespace: {}", namespace_id);

    // Invite the member; it joins only once it accepts
    let joined = invite_and_accept(
        &owner_token,
        namespace_id,
        member_id,
        &member_token,
        "member",
    )
    .await?;
    println!("✓ Member accepted the invite:");
    println!("{}\n", serde_json::to_string_pretty(&joined)?);

    assert_eq!(
        joined["identity_id"].as_str().unwrap(),
        member_id.to_string()
    );
    assert_eq!(joined["role"].as_str().unwrap(), "member");

    // List members
    let members_response = send_authenticated_request(
        reqwest::Method::GET,
        &format!("/v1/namespaces/{}/members", namespace_id),
        None,
        &owner_token,
    )
    .await?;

    let members = members_response["members"].as_array().unwrap();
    assert_eq!(members.len(), 2); // Owner + member
    println!("✓ Listed members: {}", members.len());

    // Update member role to admin
    let update_request = json!({
        "role": "admin"
    });

    let update_response = send_authenticated_request(
        reqwest::Method::PATCH,
        &format!("/v1/namespaces/{}/members/{}", namespace_id, member_id),
        Some(&update_request),
        &owner_token,
    )
    .await?;

    assert_eq!(update_response["role"].as_str().unwrap(), "admin");
    println!("✓ Updated member role to admin");

    // Remove member
    let client = reqwest::Client::new();
    let url = format!(
        "http://127.0.0.1:9999/v1/namespaces/{}/members/{}",
        namespace_id, member_id
    );
    let response = client
        .delete(&url)
        .header("Authorization", format!("Bearer {}", owner_token))
        .send()
        .await?;

    assert!(response.status().is_success());
    println!("✓ Removed member");

    // Verify member is gone
    let members_response = send_authenticated_request(
        reqwest::Method::GET,
        &format!("/v1/namespaces/{}/members", namespace_id),
        None,
        &owner_token,
    )
    .await?;

    let members = members_response["members"].as_array().unwrap();
    assert_eq!(members.len(), 1); // Only owner
    println!("✓ Member removed from list");

    server.stop()?;
    println!("\n=== Test Passed ===");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn test_namespace_role_permissions() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== Namespace Role Permissions Test ===\n");

    setup_test_environment()?;
    let server = TestServer::start().await?;
    server.wait_for_ready().await?;

    // Create owner
    let (_owner_id, owner_token) = create_identity_and_login().await?;

    // Create member (will be regular member)
    let (member_id, member_token) = create_identity_and_login().await?;

    // Create potential new member
    let (new_member_id, _) = create_identity_and_login().await?;

    let namespace_id = create_namespace(&owner_token, "Permission Test NS").await?;
    invite_and_accept(
        &owner_token,
        namespace_id,
        member_id,
        &member_token,
        "member",
    )
    .await?;

    println!("✓ Setup complete");

    // Test: Regular member cannot add new members
    let add_attempt = json!({
        "identity_id": new_member_id,
        "role": "member"
    });

    let client = reqwest::Client::new();
    let url = format!(
        "http://127.0.0.1:9999/v1/namespaces/{}/members",
        namespace_id
    );
    let response = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", member_token))
        .json(&add_attempt)
        .send()
        .await?;

    let status = response.status();
    let body = response.text().await?;
    assert!(status.is_client_error(), "{status}: {body}");
    println!("✓ Regular member cannot add new members (permission denied)");

    // Test: Regular member cannot update namespace
    let update_ns = json!({ "name": "New Name" });
    let url = format!("http://127.0.0.1:9999/v1/namespaces/{}", namespace_id);
    let response = client
        .patch(&url)
        .header("Authorization", format!("Bearer {}", member_token))
        .json(&update_ns)
        .send()
        .await?;

    assert!(response.status().is_client_error());
    println!("✓ Regular member cannot update namespace (permission denied)");

    // Test: Owner can update namespace
    let update_response = send_authenticated_request(
        reqwest::Method::PATCH,
        &format!("/v1/namespaces/{}", namespace_id),
        Some(&update_ns),
        &owner_token,
    )
    .await?;

    assert_eq!(update_response["name"].as_str().unwrap(), "New Name");
    println!("✓ Owner can update namespace");

    server.stop()?;
    println!("\n=== Test Passed ===");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn test_namespace_deactivation_flow() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== Namespace Deactivation Flow Test ===\n");

    setup_test_environment()?;
    let server = TestServer::start().await?;
    server.wait_for_ready().await?;

    let (_owner_id, owner_token) = create_identity_and_login().await?;

    let namespace_id = create_namespace(&owner_token, "Deactivation Test NS").await?;
    println!("✓ Created namespace");

    // Deactivate namespace
    let client = reqwest::Client::new();
    let url = format!(
        "http://127.0.0.1:9999/v1/namespaces/{}/deactivate",
        namespace_id
    );
    let response = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", owner_token))
        .send()
        .await?;

    assert!(response.status().is_success());
    println!("✓ Deactivated namespace");

    // Verify namespace is inactive
    let ns_response = send_authenticated_request(
        reqwest::Method::GET,
        &format!("/v1/namespaces/{}", namespace_id),
        None,
        &owner_token,
    )
    .await?;

    assert!(!ns_response["active"].as_bool().unwrap());
    println!("✓ Namespace is inactive");

    // Reactivate namespace
    let url = format!(
        "http://127.0.0.1:9999/v1/namespaces/{}/reactivate",
        namespace_id
    );
    let response = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", owner_token))
        .send()
        .await?;

    assert!(response.status().is_success());
    println!("✓ Reactivated namespace");

    // Verify namespace is active again
    let ns_response = send_authenticated_request(
        reqwest::Method::GET,
        &format!("/v1/namespaces/{}", namespace_id),
        None,
        &owner_token,
    )
    .await?;

    assert!(ns_response["active"].as_bool().unwrap());
    println!("✓ Namespace is active again");

    // Delete namespace (it has no other members)
    let url = format!("http://127.0.0.1:9999/v1/namespaces/{}", namespace_id);
    let response = client
        .delete(&url)
        .header("Authorization", format!("Bearer {}", owner_token))
        .send()
        .await?;

    assert!(response.status().is_success());
    println!("✓ Deleted namespace");

    server.stop()?;
    println!("\n=== Test Passed ===");
    Ok(())
}
