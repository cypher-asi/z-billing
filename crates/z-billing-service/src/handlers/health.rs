//! Health check handlers.

use std::sync::OnceLock;

use axum::Json;
use serde::Serialize;

/// Health check response.
#[derive(Debug, Serialize)]
pub struct HealthResponse {
    /// Service status.
    pub status: String,
    /// Service name.
    pub service: String,
    /// Service version.
    pub version: String,
    /// Full git commit SHA (40 lowercase hex characters) this build was made
    /// from, or `null` when the build did not record one (local builds).
    pub commit: Option<String>,
}

/// Commit recorded at compile time. `scripts/build-vercel-prebuilt.sh` sets
/// `ZPAY_GIT_COMMIT` to the checked-out commit for production builds; rustc
/// tracks the variable, so cargo rebuilds when it changes.
const BUILD_COMMIT: Option<&str> = option_env!("ZPAY_GIT_COMMIT");

/// Runtime fallback: Vercel's system variable, when the project exposes it.
const RUNTIME_COMMIT_VAR: &str = "VERCEL_GIT_COMMIT_SHA";

/// The commit this process was built from, resolved once.
#[must_use]
pub fn build_commit() -> Option<&'static str> {
    static COMMIT: OnceLock<Option<String>> = OnceLock::new();
    COMMIT
        .get_or_init(|| {
            resolve_commit(
                BUILD_COMMIT,
                std::env::var(RUNTIME_COMMIT_VAR).ok().as_deref(),
            )
        })
        .as_deref()
}

/// Picks the build-time commit, else the runtime one. Only a full SHA-1
/// (40 hex characters, any case) is accepted and it is reported in lowercase;
/// anything else is ignored, so `/health` never echoes arbitrary text.
#[must_use]
pub fn resolve_commit(build_time: Option<&str>, runtime: Option<&str>) -> Option<String> {
    [build_time, runtime]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase)
}

/// Health check endpoint. Static: no database, no side effects.
pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_string(),
        service: "z-billing".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        commit: build_commit().map(str::to_string),
    })
}

#[cfg(test)]
mod tests {
    use super::resolve_commit;

    const SHA: &str = "6f078134a1b2c3d4e5f60718293a4b5c6d7e8f90";

    #[test]
    fn build_time_commit_wins() {
        let other = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(resolve_commit(Some(SHA), Some(other)).as_deref(), Some(SHA));
    }

    #[test]
    fn runtime_commit_is_the_fallback() {
        assert_eq!(resolve_commit(None, Some(SHA)).as_deref(), Some(SHA));
        assert_eq!(resolve_commit(Some(""), Some(SHA)).as_deref(), Some(SHA));
    }

    #[test]
    fn commit_is_trimmed_and_lowercased() {
        let upper = format!(" {}\n", SHA.to_ascii_uppercase());
        assert_eq!(resolve_commit(Some(&upper), None).as_deref(), Some(SHA));
    }

    #[test]
    fn anything_but_a_full_sha_is_ignored() {
        for bad in [
            "",
            "6f07813",
            "not-a-commit",
            "6f078134a1b2c3d4e5f60718293a4b5c6d7e8f90-dirty",
            "zz078134a1b2c3d4e5f60718293a4b5c6d7e8f90",
            "<script>alert(1)</script>0000000000000000",
        ] {
            assert_eq!(resolve_commit(Some(bad), Some(bad)), None, "{bad:?}");
        }
        assert_eq!(resolve_commit(None, None), None);
    }
}
