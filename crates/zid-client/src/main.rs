/*!
 * Zero-Auth Client
 *
 * Official client for integrating applications with zid:
 * 1. Create an identity with client-side cryptography
 * 2. Authenticate using machine key challenge-response
 * 3. Use JWT tokens to access protected resources
 * 4. Refresh tokens when they expire
 * 5. Validate tokens via introspection
 *
 * Usage:
 *   cargo run -p client -- create-identity
 *   cargo run -p client -- login
 *   cargo run -p client -- validate-token <token>
 *   cargo run -p client -- refresh-token
 *   cargo run -p zid-client -- create-service-identity --name aura-gateway --out aura-gateway.credential
 *   cargo run -p zid-client -- service-token --audience z-billing --credential-file aura-gateway.credential
 */

mod commands;
mod storage;
mod types;

use anyhow::Result;
use clap::{Parser, Subcommand};
use uuid::Uuid;

// CLI structure
#[derive(Parser)]
#[command(name = "client")]
#[command(about = "Official client for zid integration")]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Zero-auth server URL
    #[arg(short, long, default_value = "http://127.0.0.1:9999")]
    server: String,
}

#[derive(Subcommand)]
enum Commands {
    /// Create a new identity on the zid server
    CreateIdentity {
        /// Device name
        #[arg(short, long, default_value = "Example Client Device")]
        device_name: String,

        /// Device platform
        #[arg(short, long, default_value = "rust-app")]
        platform: String,
    },
    /// Login with machine key authentication
    Login,
    /// Add email credential to your identity
    AddEmail {
        /// Email address
        #[arg(short, long)]
        email: String,

        /// Password
        #[arg(short, long)]
        password: String,
    },
    /// Login with email and password
    LoginEmail {
        /// Email address
        #[arg(short, long)]
        email: String,

        /// Password
        #[arg(short, long)]
        password: String,
    },
    /// Validate a JWT token
    ValidateToken {
        /// JWT token to validate
        token: String,
    },
    /// Refresh the access token
    RefreshToken,
    /// Show stored credentials
    ShowCredentials,
    /// Test protected endpoint (simulates your app's protected API)
    TestProtected,
    /// On a NEW machine: create its own key and write an enrollment request
    RequestEnrollment {
        /// Identity to join
        #[arg(short, long)]
        identity_id: Uuid,

        /// Device name
        #[arg(short, long, default_value = "New Device")]
        device_name: String,

        /// Device platform
        #[arg(short, long, default_value = "rust-app")]
        platform: String,

        /// File the request token is written to
        #[arg(short, long, default_value = "enrollment-request.txt")]
        out: std::path::PathBuf,
    },
    /// On a signed-in machine: approve a new machine's enrollment request
    EnrollMachine {
        /// Request file written by `request-enrollment`, or the token itself
        #[arg(short, long)]
        request: String,
    },
    /// List all enrolled machines
    ListMachines,
    /// Revoke a machine
    RevokeMachine {
        /// Machine ID to revoke
        machine_id: String,

        /// Reason for revocation
        #[arg(short, long, default_value = "Manual revocation")]
        reason: String,
    },
    /// Operator: create a service identity (not a person) with one machine
    /// key, and write the service's credential to a new 0600 file
    CreateServiceIdentity {
        /// Service name, [a-z0-9-] (its SERVICE_CLIENTS client_id)
        #[arg(short, long)]
        name: String,

        /// The audience it will sign in for
        #[arg(short, long, default_value = "z-billing")]
        audience: String,

        /// New file the credential is written to (never overwritten)
        #[arg(short, long)]
        out: std::path::PathBuf,
    },
    /// Sign in with a service credential for its audience and print the
    /// access token (what the service itself does)
    ServiceToken {
        /// The audience to sign in for
        #[arg(short, long, default_value = "z-billing")]
        audience: String,

        /// Env file written by `create-service-identity`; without it, read
        /// ZAUTH_IDENTITY_ID, ZAUTH_MACHINE_ID and ZAUTH_MACHINE_KEY
        #[arg(long)]
        credential_file: Option<std::path::PathBuf>,
    },
    /// Recover an identity onto this device from Neural Shards (no login needed)
    Recover {
        /// Identity to recover (it keeps this ID)
        #[arg(short, long)]
        identity_id: Uuid,

        /// Neural Shards (hex), 3 to 5: `-S a -S b -S c` or `-S a b c`
        #[arg(short = 'S', long, required = true, num_args = 1..=5)]
        shard: Vec<String>,

        /// Device name for the recovery machine
        #[arg(short, long, default_value = "Recovery Device")]
        device_name: String,

        /// Device platform
        #[arg(short, long, default_value = "rust-app")]
        platform: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::CreateIdentity {
            device_name,
            platform,
        } => commands::identity::create_identity(&cli.server, &device_name, &platform).await?,

        Commands::Login => commands::auth::login(&cli.server).await?,

        Commands::AddEmail { email, password } => {
            commands::credentials::add_email(&cli.server, &email, &password).await?
        }

        Commands::LoginEmail { email, password } => {
            commands::auth::login_email(&cli.server, &email, &password).await?
        }

        Commands::ValidateToken { token } => {
            commands::tokens::validate_token(&cli.server, &token).await?
        }

        Commands::RefreshToken => commands::tokens::refresh_token(&cli.server).await?,

        Commands::ShowCredentials => commands::show::show_credentials()?,

        Commands::TestProtected => commands::tokens::test_protected(&cli.server).await?,

        Commands::RequestEnrollment {
            identity_id,
            device_name,
            platform,
            out,
        } => {
            let machine = commands::enrollment::NewMachine {
                identity_id,
                device_name: &device_name,
                platform: &platform,
            };
            commands::enrollment::request_enrollment(&machine, &out)?
        }

        Commands::EnrollMachine { request } => {
            commands::enrollment::enroll_machine(&cli.server, &request).await?
        }

        Commands::ListMachines => commands::machines::list_machines(&cli.server).await?,

        Commands::RevokeMachine { machine_id, reason } => {
            commands::machines::revoke_machine(&cli.server, &machine_id, &reason).await?
        }

        Commands::CreateServiceIdentity {
            name,
            audience,
            out,
        } => {
            commands::service::create_service_identity(&cli.server, &name, &audience, &out).await?
        }

        Commands::ServiceToken {
            audience,
            credential_file,
        } => {
            commands::service::service_token(&cli.server, credential_file.as_deref(), &audience)
                .await?
        }

        Commands::Recover {
            identity_id,
            shard,
            device_name,
            platform,
        } => {
            commands::recovery::recover(&cli.server, identity_id, &shard, &device_name, &platform)
                .await?
        }
    }

    Ok(())
}
