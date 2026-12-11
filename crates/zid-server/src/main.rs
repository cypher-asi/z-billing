use anyhow::Result;
use std::net::SocketAddr;
use std::sync::Arc;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use zid_server::{
    config::Config,
    create_router, spawn_cleanup_task,
    state::{migrate_database, AppState},
    web_app::{web_app_dir_from_env, with_web_app},
    CRON_SECRET_ENV,
};

struct CliArgs {
    generate_key: bool,
    help: bool,
    migrate: bool,
}

fn parse_args() -> CliArgs {
    let args: Vec<String> = std::env::args().collect();
    CliArgs {
        generate_key: args.iter().any(|a| a == "--generate-key" || a == "-g"),
        help: args.iter().any(|a| a == "--help" || a == "-h"),
        migrate: args.iter().any(|a| a == "--migrate"),
    }
}

fn print_help() {
    eprintln!(
        r#"zid-server - Zero-ID Identity Server

USAGE:
    cargo run -p zid-server [OPTIONS]

OPTIONS:
    -g, --generate-key   Generate a random SERVICE_MASTER_KEY for this session
                         (sets RUN_MODE=dev automatically)
        --migrate        Apply the storage migrations and exit (for a deploy
                         step or an operator; reads only the storage
                         variables below)
    -h, --help           Print this help

ENVIRONMENT VARIABLES:
    RUN_MODE                      dev or prod (default: prod)
    SERVICE_MASTER_KEY            64-char hex key (required in prod)
    BIND_ADDRESS                  Listen address (default: 127.0.0.1:9999)
    PORT                          Port to listen on all interfaces when
                                  BIND_ADDRESS is unset (set by Vercel)
    STORAGE_BACKEND               postgres, rocksdb or memory (memory only with
                                  RUN_MODE=dev; rocksdb refused when VERCEL is
                                  set). Default: postgres when DATABASE_URL is
                                  set, else rocksdb
    DATABASE_URL                  Pooled Postgres URL; selects Postgres storage
                                  (required unless built with
                                  --features rocksdb)
    DATABASE_URL_UNPOOLED         Direct Postgres URL used for migrations
                                  (default: DATABASE_URL)
    DATABASE_POOL_MAX_CONNECTIONS Pool size per instance (default: 5)
    DATABASE_MIGRATE_ON_START     Apply migrations at startup (default: true)
    DATABASE_PATH                 RocksDB path when DATABASE_URL is unset
                                  (default: ./data/zid.db)
    DATABASE_ALLOW_PLAINTEXT_HOST Local proofs only: the one single-label
                                  Postgres host (e.g. a container name) that
                                  keeps the URL's sslmode instead of the forced
                                  verify-full; refused when VERCEL is set
    CRON_SECRET                   When set, cleanup runs only on GET /cron/cleanup
    WEB_APP_DIR                   Built web app (web/dist) to serve at / as the
                                  fallback of the API routes (default: none)
    INTEGRATIONS_ENABLED          true/false (default: true); integration
                                  services authenticate with API keys
    ADMIN_IDENTITY_IDS            Comma-separated self-sovereign identity ids
                                  allowed to call /v1/admin/* (default: none)
    ADMIN_MAX_AUTH_AGE_SECS       Admin sign-in must be this recent (default: 300)
    CLIENT_IP_HEADER              Header with the client IP, or none
                                  (default: x-vercel-forwarded-for when VERCEL is set)
    RUST_LOG                      Log level (default: zid_server=debug)

EXAMPLES:
    # Development with auto-generated key
    cargo run -p zid-server -- --generate-key

    # Production with explicit key
    SERVICE_MASTER_KEY=<your-key> cargo run -p zid-server --release
"#
    );
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args();

    if args.help {
        print_help();
        return Ok(());
    }
    if args.generate_key {
        generate_dev_key();
    }
    init_tracing();

    if args.migrate {
        let storage = Config::storage_from_env()?;
        migrate_database(&storage).await?;
        return Ok(());
    }

    let config = Config::from_env()?;
    let bind_address = config.bind_address;
    let app_base_url = config.email.app_base_url.clone();
    tracing::info!("Starting zid server on {}", bind_address);

    let state = Arc::new(AppState::new(config).await?);
    start_cleanup(&state);
    let mut app = create_router(state);
    if let Some(dir) = web_app_dir_from_env() {
        app = with_web_app(app, &dir, &app_base_url);
    }

    let listener = tokio::net::TcpListener::bind(&bind_address).await?;
    tracing::info!("Server listening on {}", bind_address);

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;

    Ok(())
}

/// `--generate-key`: a random SERVICE_MASTER_KEY for this session, dev mode.
fn generate_dev_key() {
    use rand::RngCore;
    let mut key = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut key);
    let key_hex = hex::encode(key);

    std::env::set_var("RUN_MODE", "dev");
    std::env::set_var("SERVICE_MASTER_KEY", &key_hex);

    eprintln!("=== zid Dev Server ===");
    eprintln!();
    eprintln!("Generated SERVICE_MASTER_KEY for this session:");
    eprintln!("  {}", key_hex);
    eprintln!();
    eprintln!("Note: Tokens from this session won't work after restart.");
    eprintln!();
}

fn init_tracing() {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "zid_server=debug,tower_http=debug".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();
}

/// Run cleanup in-process unless a scheduler owns it.
///
/// With `CRON_SECRET` set (Vercel), instances are short-lived and the cron job
/// calls `GET /cron/cleanup`; a timer loop per instance would only burn CPU.
fn start_cleanup(state: &Arc<AppState>) {
    let cron_owns_cleanup = std::env::var(CRON_SECRET_ENV).is_ok_and(|s| !s.is_empty());
    if cron_owns_cleanup {
        tracing::info!("{CRON_SECRET_ENV} set: cleanup runs on GET /cron/cleanup");
    } else {
        spawn_cleanup_task(state);
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }

    tracing::info!("Graceful shutdown initiated");
}
