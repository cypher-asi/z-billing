//! zauth end-to-end proof: runs zid-server's core flows against a base URL
//! and prints PASS/FAIL/SKIP per step. Exit code 0 only when nothing failed.
//!
//! Every record it creates is test data, labelled `zauth-proof TEST DATA
//! <run-id>`; test emails use the reserved, undeliverable example.com domain.
//! The server has no delete endpoint for identities, so these records stay.

mod api;
mod ctx;
mod jwt;
mod keys;
mod opaque;
mod report;
mod suites;
mod wallet;

use std::process::ExitCode;
use std::time::Instant;

use anyhow::{bail, Result};

use crate::api::Api;
use crate::ctx::Ctx;
use crate::report::Report;

const USAGE: &str = "usage: zid-prove <base-url>   (or set ZID_BASE_URL)
  optional env: CRON_SECRET  shared secret of the /cron routes
                ZID_PROVE_ADMIN_IDENTITY_ID  identity id the server lists in
                ADMIN_IDENTITY_IDS; enables the admin and integrations checks";

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("error: {error:#}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn base_url() -> Result<String> {
    let arg = std::env::args().nth(1);
    if matches!(arg.as_deref(), Some("-h" | "--help")) {
        println!("{USAGE}");
        std::process::exit(0);
    }
    let url = arg
        .or_else(|| std::env::var("ZID_BASE_URL").ok())
        .unwrap_or_default();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        bail!("a base URL starting with http:// or https:// is required");
    }
    Ok(url)
}

fn admin_identity_id() -> Result<Option<uuid::Uuid>> {
    match std::env::var("ZID_PROVE_ADMIN_IDENTITY_ID") {
        Ok(raw) if !raw.trim().is_empty() => Ok(Some(raw.trim().parse()?)),
        _ => Ok(None),
    }
}

async fn run() -> Result<bool> {
    let base = base_url()?;
    let run_id = format!("{}-{:04x}", keys::now(), rand::random::<u16>());
    let mut ctx = Ctx {
        api: Api::new(&base)?,
        report: Report::default(),
        cron_secret: std::env::var("CRON_SECRET").ok().filter(|s| !s.is_empty()),
        jwks: None,
        admin_identity_id: admin_identity_id()?,
        run_id,
    };
    println!("zauth proof against {base}");
    println!("test data label: {}", ctx.label());
    let started = Instant::now();
    run_suites(&mut ctx).await;
    Ok(ctx.report.finish(started))
}

/// Order matters: recovery revokes the first device and signs out every
/// session of the self-custody identity, so it runs last.
async fn run_suites(ctx: &mut Ctx) {
    suites::public::run(ctx).await;
    let identity = suites::self_custody::run(ctx).await;
    if let Some(identity) = &identity {
        suites::sessions::run(ctx, identity).await;
        suites::machines::run(ctx, identity).await;
    }
    suites::email::run(ctx).await;
    let managed = ctx.report.keep(
        "Wallet sign-up gives a second (managed) identity for the cross-identity checks",
        suites::wallet::second_identity(ctx).await,
    );
    if let (Some(identity), Some((_, managed_session))) = (&identity, &managed) {
        let other = identity.keys.identity_id.to_string();
        let hidden =
            suites::self_custody::other_identity_hidden(ctx, managed_session, &other).await;
        ctx.report
            .check("GET /v1/identity/:id hides other identities (404)", hidden);
    }
    suites::linking::run(ctx, identity.as_ref()).await;
    suites::wallet::run(ctx).await;
    suites::upgrade::run(ctx).await;
    match &identity {
        Some(identity) => {
            let member = managed.as_ref().map(|(id, _)| id.as_str());
            suites::namespaces::run(ctx, &identity.session, member).await;
            suites::admin::run(ctx, &identity.session, member).await;
            suites::recovery::run(ctx, identity).await;
        }
        None => ctx.report.skip(
            "Namespaces and recovery",
            "self-custody identity was not created",
        ),
    }
}
