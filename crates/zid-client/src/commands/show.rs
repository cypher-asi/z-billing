/*!
 * Show credentials command
 */

use anyhow::Result;
use colored::*;

use crate::storage::{default_session_dir, load_credentials, load_session};

pub fn show_credentials() -> Result<()> {
    println!("{}", "=== Stored Credentials ===".bold().cyan());

    let credentials = load_credentials(&default_session_dir())?;
    print_credentials(&credentials);
    print_session_if_exists();

    Ok(())
}

fn print_credentials(credentials: &crate::types::ClientCredentials) {
    println!("\n{}", "Credentials:".bold());
    println!("  Identity ID: {}", credentials.identity_id);
    println!("  Machine ID: {}", credentials.machine_id);
    println!("  Device Name: {}", credentials.device_name);
    println!("  Device Platform: {}", credentials.device_platform);
    println!(
        "  Identity Signing Key: {}",
        credentials
            .identity_signing_public_key
            .as_deref()
            .unwrap_or("(not known on this device)")
    );
    let storage = if credentials.neural_shards.is_some() {
        "2+1 Neural Shard Split (2 shards encrypted on device)"
    } else {
        "No Neural Shards on this device (enrolled machine; 3 shards needed)"
    };
    println!("  Neural Key Storage: {}", storage.cyan());
}

fn print_session_if_exists() {
    if let Ok(session) = load_session(&default_session_dir()) {
        println!("\n{}", "Session:".bold());
        println!("  Session ID: {}", session.session_id);
        println!("  Expires At: {}", session.expires_at);
        println!("  Access Token: {}...", session.access_token[..30].dimmed());
    } else {
        println!("\n{}", "No active session found".yellow());
    }
}
