//! Bakes the git commit the server is built from into `ZID_BUILD_COMMIT`,
//! which `/health` reports (src/build_commit.rs).
//!
//! Sources, first valid one wins (same order as the web app footer,
//! web/src/lib/commit.ts):
//! 1. `VERCEL_GIT_COMMIT_SHA`, set by Vercel's Git-integration builds.
//! 2. `GITHUB_SHA`, set by GitHub Actions (CI's clippy and test jobs).
//! 3. `GITHUB_SHA=` in `web/.build-commit`. Production is deployed by CI with
//!    `vercel deploy`, which uploads no .git and does not pass build env into
//!    the Dockerfile.vercel build, so CI writes the commit into this file and
//!    the Docker build context carries it to `cargo build`.
//!
//! Local builds are not read from `git`: tracking .git/HEAD and its refs for
//! rebuilds is fragile and would recompile zid-server on every commit. They
//! report "unknown" unless one of the variables above is set.
//!
//! Only a 40-character hex sha is accepted; anything else counts as absent.

use std::path::Path;

const COMMIT_ENV_VARS: [&str; 2] = ["VERCEL_GIT_COMMIT_SHA", "GITHUB_SHA"];
const BUILD_COMMIT_FILE: &str = "../../web/.build-commit";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for name in COMMIT_ENV_VARS {
        println!("cargo:rerun-if-env-changed={name}");
    }
    // Watched only when present: Cargo treats a missing watched file as
    // always changed, which would rebuild zid-server on every local build.
    let file = Path::new(BUILD_COMMIT_FILE);
    if file.exists() {
        println!("cargo:rerun-if-changed={BUILD_COMMIT_FILE}");
    }
    if let Some(sha) = commit_from_env().or_else(|| commit_from_file(file)) {
        println!("cargo:rustc-env=ZID_BUILD_COMMIT={sha}");
    }
}

fn commit_from_env() -> Option<String> {
    COMMIT_ENV_VARS
        .iter()
        .find_map(|name| std::env::var(name).ok().and_then(|v| normalize_sha(&v)))
}

/// The `GITHUB_SHA=` line of the KEY=VALUE file CI writes before a deploy.
fn commit_from_file(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines()
        .filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim() == "GITHUB_SHA")
        .and_then(|(_, value)| normalize_sha(value))
}

fn normalize_sha(value: &str) -> Option<String> {
    let sha = value.trim().to_ascii_lowercase();
    let is_sha = sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit());
    is_sha.then_some(sha)
}
