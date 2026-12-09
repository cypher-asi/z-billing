#!/usr/bin/env bash
# Run the zauth end-to-end proof against a zid-server.
#
# Usage:
#   ./scripts/prove-zid-server.sh <base-url>
#   ZID_BASE_URL=https://... ./scripts/prove-zid-server.sh
# Optional:
#   CRON_SECRET=...   also proves GET /cron/cleanup with the real secret
#
# The proof (crates/zid-prove) generates keys client-side, creates identities,
# signs in by every method that needs no third-party credentials, and checks
# each response. It prints PASS/FAIL/SKIP per step and exits non-zero if any
# step failed. Everything it creates is labelled "zauth-proof TEST DATA
# <run-id>" and uses @example.com emails; zid-server has no identity delete
# endpoint, so those records stay in the target database.
#
# The server allows 100 requests per minute per client IP; one run makes
# about 90. On a 429 the proof waits a minute and retries once, so avoid
# running it twice back to back.

set -euo pipefail

base_url="${1:-${ZID_BASE_URL:-}}"
if [ -z "$base_url" ]; then
    echo "usage: $0 <base-url>   (or set ZID_BASE_URL)" >&2
    exit 2
fi

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root"

# Release build: ML-DSA key generation and Argon2 (OPAQUE) are slow unoptimized.
# Build output is shown only when the build fails.
build_log="$(mktemp -t zauth-proof-build.XXXXXX.log)"
trap 'rm -f "$build_log"' EXIT
if ! cargo build --release --locked -p zid-prove >"$build_log" 2>&1; then
    cat "$build_log" >&2
    exit 2
fi
"$repo_root/target/release/zid-prove" "$base_url"
