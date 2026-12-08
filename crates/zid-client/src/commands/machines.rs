/*!
 * Machine listing and revocation (enrollment lives in `enrollment.rs`)
 */

use anyhow::{Context, Result};
use colored::*;
use uuid::Uuid;

use super::create_http_client;
use crate::storage::{default_session_dir, load_credentials, load_session};
use crate::types::ListMachinesResponse;

pub async fn list_machines(server: &str) -> Result<()> {
    println!("{}", "=== Enrolled Machines ===".bold().cyan());

    let session = load_session(&default_session_dir())?;
    let credentials = load_credentials(&default_session_dir())?;

    let machines = fetch_machines(server, &session.access_token, &credentials.identity_id).await?;
    print_machines_list(&machines);

    Ok(())
}

pub async fn revoke_machine(server: &str, machine_id_str: &str, reason: &str) -> Result<()> {
    println!("{}", "=== Revoking Machine ===".bold().cyan());

    let session = load_session(&default_session_dir())?;
    let machine_id = parse_machine_id(machine_id_str)?;

    send_revocation_request(server, &session.access_token, &machine_id, reason).await?;
    print_revocation_success(&machine_id);

    Ok(())
}

async fn fetch_machines(
    server: &str,
    access_token: &str,
    namespace_id: &Uuid,
) -> Result<ListMachinesResponse> {
    println!("\n{}", "Fetching machines...".yellow());

    let client = create_http_client()?;
    let response = client
        .get(format!(
            "{}/v1/machines?namespace_id={}",
            server, namespace_id
        ))
        .header("Authorization", format!("Bearer {}", access_token))
        .send()
        .await
        .context("Failed to fetch machines")?;

    if !response.status().is_success() {
        let status = response.status();
        let error_text = response.text().await?;
        anyhow::bail!("Failed to list machines {}: {}", status, error_text);
    }

    Ok(response.json().await?)
}

fn print_machines_list(list_response: &ListMachinesResponse) {
    println!(
        "{}",
        format!("✓ Found {} machines", list_response.machines.len()).green()
    );
    println!();

    for (i, machine) in list_response.machines.iter().enumerate() {
        println!("{}", format!("Machine #{}", i + 1).bold());
        println!("  ID: {}", machine.machine_id);
        println!(
            "  Device: {} ({})",
            machine.device_name, machine.device_platform
        );
        println!("  Created: {}", machine.created_at);
        if let Some(last_used) = &machine.last_used_at {
            println!("  Last Used: {}", last_used);
        }
        if machine.revoked {
            println!("  Status: {}", "REVOKED".red().bold());
        } else {
            println!("  Status: {}", "ACTIVE".green().bold());
        }
        println!();
    }
}

fn parse_machine_id(machine_id_str: &str) -> Result<Uuid> {
    Uuid::parse_str(machine_id_str).context("Invalid machine ID format. Expected UUID.")
}

async fn send_revocation_request(
    server: &str,
    access_token: &str,
    machine_id: &Uuid,
    reason: &str,
) -> Result<()> {
    println!("\n{}", "Sending revocation request...".yellow());
    println!("  Machine ID: {}", machine_id);
    println!("  Reason: {}", reason);

    let client = create_http_client()?;
    let response = client
        .delete(format!("{}/v1/machines/{}", server, machine_id))
        .header("Authorization", format!("Bearer {}", access_token))
        .json(&serde_json::json!({
            "reason": reason
        }))
        .send()
        .await
        .context("Failed to send revocation request")?;

    if !response.status().is_success() {
        let status = response.status();
        let error_text = response.text().await?;
        anyhow::bail!("Revocation failed {}: {}", status, error_text);
    }

    Ok(())
}

fn print_revocation_success(machine_id: &Uuid) {
    println!("{}", "✓ Machine revoked successfully!".green().bold());
    println!("\n{}", "Effects:".bold());
    println!("  • Machine marked as revoked");
    println!("  • All active sessions terminated");
    println!("  • Machine cannot authenticate anymore");
    println!("  • Event published to integrations");
    println!(
        "\n{}",
        format!("Machine {} has been permanently revoked.", machine_id).dimmed()
    );
}
