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

/// The operator console shell page and its nine fingerprinted assets (the
/// React bundles, the console's own files and the four Inter faces).
const SHELL_SRC: &str = r"^/(?:operator/?)?$";
const ASSETS_SRC: &str = r"^/operator/assets/([a-f0-9]{64}/(?:api\.js|app\.js|react(?:-dom)?\.production\.min\.js|style\.css|inter-latin-(?:400|500|600|700)-normal\.woff2))$";

#[test]
fn billing_function_packaging_is_unchanged() {
    let config = vercel_json();
    assert_eq!(
        config.pointer("/outputDirectory"),
        Some(&Value::from("vercel-static"))
    );
    assert_eq!(
        config.pointer("/routes"),
        Some(&serde_json::json!([
            {
                "src": SHELL_SRC,
                "methods": ["GET", "HEAD"],
                "dest": "/operator/index.html",
                "headers": { "Cache-Control": "no-store" }
            },
            {
                "src": ASSETS_SRC,
                "methods": ["GET", "HEAD"],
                "dest": "/operator/assets/$1",
                "headers": { "Cache-Control": "public, max-age=31536000, immutable" }
            },
            { "src": "/.*", "dest": "/api/billing" }
        ])),
        "only the operator shell and its fingerprinted assets may be served \
         statically; every other request must route to the api/billing function"
    );
}

/// Only GET/HEAD of the locked shell page and of the nine fingerprinted
/// assets bypass the billing function; the catch-all to /api/billing is the
/// last route, so nothing after it can shadow or widen it.
#[test]
fn only_locked_shell_and_fingerprinted_assets_bypass_billing() {
    let config = vercel_json();
    let routes = config
        .pointer("/routes")
        .and_then(Value::as_array)
        .expect("vercel.json must define a routes array");
    let (last, static_routes) = routes.split_last().expect("routes must not be empty");
    assert_eq!(
        last,
        &serde_json::json!({ "src": "/.*", "dest": "/api/billing" }),
        "the last route must be the plain catch-all to /api/billing"
    );
    for route in routes {
        let src = route.get("src").and_then(Value::as_str).unwrap_or_default();
        assert!(
            route.get("handle").is_none() && route.get("continue").is_none(),
            "route {src} must not use handle/continue phases"
        );
    }
    let allowed = [
        (SHELL_SRC, "/operator/index.html", "no-store"),
        (
            ASSETS_SRC,
            "/operator/assets/$1",
            "public, max-age=31536000, immutable",
        ),
    ];
    assert_eq!(
        static_routes.len(),
        allowed.len(),
        "only the shell page and the fingerprinted assets may bypass /api/billing"
    );
    for (route, (src, dest, cache)) in static_routes.iter().zip(allowed) {
        assert_eq!(route.get("src"), Some(&Value::from(src)));
        assert_eq!(route.get("dest"), Some(&Value::from(dest)));
        assert_eq!(
            route.get("methods"),
            Some(&serde_json::json!(["GET", "HEAD"])),
            "{src} must be limited to GET and HEAD"
        );
        assert_eq!(
            route.get("headers"),
            Some(&serde_json::json!({ "Cache-Control": cache })),
            "{src} must set Cache-Control: {cache}"
        );
        let object = route.as_object().expect("routes are objects");
        assert!(
            object
                .keys()
                .all(|key| ["src", "dest", "methods", "headers"].contains(&key.as_str())),
            "{src} has unexpected keys: {:?}",
            object.keys().collect::<Vec<_>>()
        );
        assert!(
            src.starts_with("^/") && src.ends_with('$'),
            "{src} must be anchored at both ends"
        );
        assert!(
            src == SHELL_SRC || src.contains("[a-f0-9]{64}/"),
            "asset route {src} must require a 64-hex version directory"
        );
    }
    // The fingerprinted-asset pattern names exactly the nine allowlisted
    // files: no wildcard file name, no LICENSE, no source maps.
    for forbidden in [".*", ".+", "[^", "LICENSE", ".map", "index"] {
        assert!(
            !ASSETS_SRC.contains(forbidden),
            "asset route must not contain {forbidden}"
        );
    }
}

/// The prebuilt release builds the operator shell with plain Node
/// (`node build.mjs`, vendored React) before `vercel build`, and never runs a
/// package manager install.
#[test]
fn prebuild_builds_operator_shell_with_node_before_vercel_packaging() {
    let path = Path::new(ROOT).join("scripts/build-vercel-prebuilt.sh");
    let script = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{} is unreadable: {error}", path.display()));
    let code: String = script
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .map(|line| format!("{line}\n"))
        .collect();
    let build_shell = code
        .find("(cd operator-app && rm -rf dist && node build.mjs)")
        .expect("build-vercel-prebuilt.sh must run `(cd operator-app && rm -rf dist && node build.mjs)`");
    let stage = code
        .find("vercel-static/operator")
        .expect("build-vercel-prebuilt.sh must stage the shell into vercel-static/operator");
    let package = code
        .find("\"$vercel_cli\" build --prod")
        .expect("build-vercel-prebuilt.sh must run `vercel build --prod`");
    assert!(
        build_shell < stage && stage < package,
        "the operator shell must be built and staged before Vercel packaging"
    );
    assert!(
        code.contains(" python3 node; do"),
        "build-vercel-prebuilt.sh must require node on PATH"
    );
    for forbidden in [
        "npm ci",
        "npm install",
        "npm i ",
        "npm run",
        "npx ",
        "yarn",
        "pnpm",
    ] {
        assert!(
            !script.contains(forbidden),
            "build-vercel-prebuilt.sh must not run `{forbidden}`; the shell builds with `node build.mjs` only"
        );
    }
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

/// Production is migrated by the tested `zpay-migrate` binary before the new
/// code is deployed, and a release without the database secret stops first.
/// See docs/production-migrations.md.
#[test]
fn production_is_migrated_before_it_is_deployed() {
    let path = Path::new(ROOT).join(".github/workflows/ci.yml");
    let workflow = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{} is unreadable: {error}", path.display()));
    let start = workflow
        .find("\n  deploy-production:\n")
        .expect("ci.yml must define the deploy-production job");
    let job = &workflow[start..];
    let position = |needle: &str| {
        job.find(needle)
            .unwrap_or_else(|| panic!("deploy-production in ci.yml must contain `{needle}`"))
    };
    let settings = position("- name: Check release settings");
    let secret_check = position("HAS_DATABASE_URL: ${{ secrets.DATABASE_URL != '' }}");
    let migrate = position("- name: Migrate production database");
    let apply = position("zpay-migrate\" apply");
    let deploy = position("- name: Deploy prebuilt output to Vercel production");
    assert!(
        settings < secret_check && secret_check < migrate,
        "the DATABASE_URL presence check must run in Check release settings, before migrating"
    );
    assert!(
        migrate < apply && apply < deploy,
        "production must be migrated before the deploy step"
    );
    assert!(
        position("EXPECTED_SHA256: ${{ needs.ci.outputs.migrate_sha256 }}") < migrate,
        "the upgrade tool must be the checksummed binary ci built"
    );
    assert!(
        workflow.contains("migrate_sha256: ${{ steps.package-migrate.outputs.sha256 }}"),
        "ci must report the upgrade tool's checksum"
    );
}
