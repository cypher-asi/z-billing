//! The git commit this server was built from, as `/health` reports it.
//!
//! The build script (build.rs) bakes the sha into `ZID_BUILD_COMMIT` at
//! compile time; that is the primary source because it names the code that
//! is actually running. When the build had no commit, `VERCEL_GIT_COMMIT_SHA`
//! is read once at run time as a fallback, for Vercel deployments that
//! expose their system variables to the container. With neither, both fields
//! read [`UNKNOWN_COMMIT`] so `/health` still answers.

use std::sync::OnceLock;

/// Placeholder for `commit` and `commit_short` when no commit is known.
pub const UNKNOWN_COMMIT: &str = "unknown";

/// Length of the short sha, the same as `git log --oneline` and the web
/// app footer.
const SHORT_SHA_LEN: usize = 7;

/// Full and short sha of the build, or [`UNKNOWN_COMMIT`] for both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildCommit {
    pub full: String,
    pub short: String,
}

impl BuildCommit {
    /// The commit from the build-time value, else the run-time one. Each
    /// must be a 40-character hex sha; anything else counts as absent.
    pub fn resolve(build_time: Option<&str>, run_time: Option<&str>) -> Self {
        match build_time
            .and_then(normalize_sha)
            .or_else(|| run_time.and_then(normalize_sha))
        {
            Some(full) => Self {
                short: full.chars().take(SHORT_SHA_LEN).collect(),
                full,
            },
            None => Self {
                full: UNKNOWN_COMMIT.to_string(),
                short: UNKNOWN_COMMIT.to_string(),
            },
        }
    }
}

/// The commit of the running binary, resolved on first use.
pub fn build_commit() -> &'static BuildCommit {
    static COMMIT: OnceLock<BuildCommit> = OnceLock::new();
    COMMIT.get_or_init(|| {
        let run_time = std::env::var("VERCEL_GIT_COMMIT_SHA").ok();
        BuildCommit::resolve(option_env!("ZID_BUILD_COMMIT"), run_time.as_deref())
    })
}

fn normalize_sha(value: &str) -> Option<String> {
    let sha = value.trim().to_ascii_lowercase();
    let is_sha = sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit());
    is_sha.then_some(sha)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER: &str = "fedcba9876543210fedcba9876543210fedcba98";

    fn known(sha: &str) -> BuildCommit {
        BuildCommit {
            full: sha.to_string(),
            short: sha[..7].to_string(),
        }
    }

    fn unknown() -> BuildCommit {
        BuildCommit {
            full: UNKNOWN_COMMIT.to_string(),
            short: UNKNOWN_COMMIT.to_string(),
        }
    }

    #[test]
    fn resolves_build_time_then_run_time_then_unknown() {
        let upper = SHA.to_ascii_uppercase();
        let padded = format!(" {SHA}\n");
        let cases: [(Option<&str>, Option<&str>, BuildCommit); 8] = [
            (Some(SHA), Some(OTHER), known(SHA)),
            (Some(SHA), None, known(SHA)),
            (None, Some(OTHER), known(OTHER)),
            (Some("not-a-sha"), Some(OTHER), known(OTHER)),
            (Some(&upper), None, known(SHA)),
            (Some(&padded), None, known(SHA)),
            (None, None, unknown()),
            (Some(""), Some(&SHA[..39]), unknown()),
        ];
        for (build_time, run_time, expected) in cases {
            let got = BuildCommit::resolve(build_time, run_time);
            assert_eq!(got, expected, "{build_time:?} {run_time:?}");
        }
    }

    #[test]
    fn short_sha_is_the_first_seven_characters() {
        assert_eq!(BuildCommit::resolve(Some(SHA), None).short, "0123456");
    }
}
