//! Keeps Vercel's Git integration from deploying this repository.
//!
//! Production deploys only happen through the `deploy-production` job in
//! `.github/workflows/ci.yml`, which releases each commit on `main` after its
//! tests pass. If Vercel's Git integration deployed as well, every commit
//! would be deployed twice, once without waiting for CI. Vercel reads
//! `vercel.json` from the deployed source, so every commit on `main` must
//! keep `git.deploymentEnabled` set to the boolean `false`, which covers all
//! branches. The per-branch object form leaves unlisted branches enabled and
//! is rejected here. See `docs/vercel-rust-preview.md` ("Vercel Git
//! deployments are disabled").
use std::path::Path;

use serde_json::Value;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn vercel_json() -> Value {
    let path = Path::new(ROOT).join("vercel.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "{} is missing or unreadable ({error}); without it Vercel deploys every pushed branch",
            path.display()
        )
    });
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{} is not valid JSON: {error}", path.display()))
}

#[test]
fn git_deployments_are_disabled_for_every_branch() {
    let config = vercel_json();
    let enabled = config.pointer("/git/deploymentEnabled");
    assert_eq!(
        enabled,
        Some(&Value::Bool(false)),
        "vercel.json must set \"git\": {{ \"deploymentEnabled\": false }}; \
         deploys go through the deploy-production job in ci.yml"
    );
    assert_ne!(
        config.pointer("/github/enabled"),
        Some(&Value::Bool(true)),
        "vercel.json must not set the legacy \"github.enabled\": true"
    );
}

#[test]
fn vercel_json_is_the_only_project_config() {
    // Vercel also accepts these files; a second config could shadow vercel.json.
    for name in [
        "vercel.ts",
        "vercel.mts",
        "vercel.js",
        "vercel.mjs",
        "vercel.cjs",
        "vercel.toml",
    ] {
        assert!(
            !Path::new(ROOT).join(name).exists(),
            "{name} exists; keep Vercel project configuration in vercel.json only"
        );
    }
}

#[test]
fn billing_function_packaging_is_unchanged() {
    let config = vercel_json();
    assert_eq!(
        config.pointer("/outputDirectory"),
        Some(&Value::from("vercel-static"))
    );
    assert_eq!(
        config.pointer("/routes"),
        Some(&serde_json::json!([{ "src": "/.*", "dest": "/api/billing" }])),
        "every request must route to the api/billing function"
    );
}

/// The release job must wait for every test job of its own run, hold the one
/// production lock without cancelling a release midway, and never run for a
/// pull request. A text check, so an edit that drops one of these is caught
/// by `cargo test` before it reaches `main` and releases itself.
#[test]
fn production_release_waits_for_tests_and_holds_one_lock() {
    let path = Path::new(ROOT).join(".github/workflows/ci.yml");
    let workflow = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{} is unreadable: {error}", path.display()));
    let start = workflow
        .find("\n  deploy-production:\n")
        .expect("ci.yml must define the deploy-production job");
    let job = &workflow[start..];
    for required in [
        "needs: [ci, postgres-tests, release-gate]",
        "needs.release-gate.outputs.deploy == 'true'",
        "github.event_name != 'pull_request'",
        "github.ref == 'refs/heads/main'",
        "environment: zpay-vercel-production-env",
        "group: vercel-production",
        "cancel-in-progress: false",
        "deploy --prebuilt --prod",
        "--confirm-release",
        "scripts/check-vercel-health.sh",
    ] {
        assert!(
            job.contains(required),
            "deploy-production in ci.yml must keep `{required}`"
        );
    }
    assert!(
        workflow.contains("needs: [ci, postgres-tests]\n"),
        "release-gate must wait for both test jobs"
    );
    assert!(
        !workflow.contains("\n  pull_request_target:"),
        "ci.yml must never run on pull_request_target"
    );
}
