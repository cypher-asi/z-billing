//! Keeps Vercel's Git integration from deploying this repository.
//!
//! Production deploys only happen through the manual `deploy-production` job
//! in `.github/workflows/ci.yml`. Vercel reads `vercel.json` from the deployed
//! source, so every commit on `main` must keep `git.deploymentEnabled` set to
//! the boolean `false`, which covers all branches. The per-branch object form
//! leaves unlisted branches enabled and is rejected here. See
//! `docs/vercel-rust-preview.md` ("Vercel Git deployments are disabled").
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
         deploys go through the manual deploy-production job"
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
