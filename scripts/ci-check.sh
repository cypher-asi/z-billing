#!/usr/bin/env bash
# ci-check.sh: the checks GitHub CI and the merge queue both run.
#
# Usage: scripts/ci-check.sh GROUP...      (groups run in the order given)
#        scripts/ci-check.sh --list        (print the steps, run nothing)
#
# Groups:
#   build     cargo build --workspace --all-targets --locked
#   test      cargo test --workspace --locked; the operator console build,
#             node tests and route coverage check; the billing bridge build
#             and its smoke test against a throwaway PostgreSQL cluster
#   postgres  every ignored test that needs only a disposable PostgreSQL
#             server (scripts/test-postgres.py), against DATABASE_URL when
#             it is set, else against a throwaway local cluster
#             (scripts/with-throwaway-postgres.py)
#
# Callers, which must not grow checks of their own (add them here):
#   .github/workflows/ci.yml            job "Build and test": build, then test
#   .github/workflows/postgres-tests.yml  postgres (with its service container)
#   .aura/merge-queue.toml              build = build; test = test postgres
#
# The Vercel prebuilt steps (install the Vercel build tools, `vercel build`,
# the prebuilt smoke test and the packaged shell check) stay in ci.yml: they
# download the Vercel CLI and zig, and the queue doesn't ship anything.
#
# PostgreSQL. The bridge smoke test and the postgres group need the server
# binaries (initdb, postgres, psql) in `/usr/bin/pg_config --bindir`. When
# they are missing the script installs them with `sudo -n apt-get`, the way
# CI always has. When that isn't possible, the steps that need them fail
# under CI (`CI=true`, or ZPAY_CHECK_REQUIRE_POSTGRES=1) and are skipped
# elsewhere with a `SKIPPED` line, so a machine without PostgreSQL still
# runs every other check. No step uses a secret: the clusters are throwaway
# and trust only local connections.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
export CARGO_TERM_COLOR="${CARGO_TERM_COLOR:-always}"

STEPS_build=(workspace_build)
STEPS_test=(workspace_test operator_console bridge_build bridge_smoke)
STEPS_postgres=(postgres_tests)

declare -A TITLE=(
  [workspace_build]="Build workspace (cargo build --workspace --all-targets --locked)"
  [workspace_test]="Test workspace (cargo test --workspace --locked)"
  [operator_console]="Build and test operator console fixtures"
  [bridge_build]="Build billing bridge (cargo build --locked -p z-billing-vercel --bin billing)"
  [bridge_smoke]="Bridge smoke test (scripts/test-vercel-bridge.py)"
  [postgres_tests]="PostgreSQL tests (scripts/test-postgres.py)"
)

workspace_build() { cargo build --workspace --all-targets --locked; }

workspace_test() { cargo test --workspace --locked; }

# Offline: vendored, integrity-checked React; loopback-only fixtures.
operator_console() {
  node operator-app/build.mjs
  node --test operator-app/test.mjs operator-app/signin.test.mjs operator-app/fixture-access.mjs \
    operator-app/billing-scenarios.test.mjs operator-app/operations-scenarios.test.mjs \
    operator-app/fixture-server.mjs
  python3 operator-app/check-coverage.py
}

# The workspace build unifies features across members. Rebuild the bridge on
# its own so target/debug/billing is the per-package binary the smoke test
# documents.
bridge_build() { cargo build --locked -p z-billing-vercel --bin billing; }

# Throwaway cluster on a private Unix socket, synthetic credentials; the
# smoke script clears its own environment and needs a non-root user.
bridge_smoke() {
  need_postgres || return $(( $? == 1 ? 0 : 1 ))
  # The queue builds with its own CARGO_TARGET_DIR, so ask cargo where the
  # binary is rather than assume target/debug/billing.
  local target_dir
  target_dir="$(cargo metadata --format-version 1 --no-deps --locked |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
  scripts/test-vercel-bridge.py "$target_dir/debug/billing"
}

postgres_tests() {
  scripts/test-postgres.py --list
  if [ -n "${DATABASE_URL:-}" ]; then
    scripts/test-postgres.py
  else
    need_postgres || return $(( $? == 1 ? 0 : 1 ))
    scripts/with-throwaway-postgres.py scripts/test-postgres.py
  fi
}

# --- PostgreSQL server binaries ---------------------------------------------

pg_ready() {
  local bindir tool
  [ -x /usr/bin/pg_config ] || return 1
  bindir="$(/usr/bin/pg_config --bindir)" || return 1
  for tool in initdb postgres psql; do
    [ -x "$bindir/$tool" ] || return 1
  done
}

install_postgres() {
  command -v apt-get >/dev/null 2>&1 || { echo "ci-check: apt-get is not available" >&2; return 1; }
  sudo -n true 2>/dev/null || { echo "ci-check: sudo needs a password here" >&2; return 1; }
  echo "ci-check: installing the PostgreSQL server binaries (apt-get)"
  sudo -n apt-get update -qq || return 1
  sudo -n env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
    postgresql libpq-dev iproute2 >/dev/null || return 1
  if ! pg_ready && [ -d /usr/lib/postgresql ]; then
    # /usr/bin/pg_config may come from libpq-dev and name a bindir without
    # the server; the server-dev package of the newest major points it there.
    local major
    major="$(ls /usr/lib/postgresql | sort -V | tail -n 1)"
    echo "ci-check: pg_config --bindir is $(/usr/bin/pg_config --bindir); installing postgresql-server-dev-$major"
    sudo -n env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      "postgresql-server-dev-$major" >/dev/null || return 1
  fi
  pg_ready
}

# 0: the binaries are there. 1: they aren't, skip the step (it is noted).
# 2: they aren't and this run requires them, fail the step. Each step runs in
# a subshell, so what it found is kept in files under $STATE.
need_postgres() {
  if [ ! -e "$STATE/pg" ]; then
    if pg_ready || install_postgres; then
      echo yes > "$STATE/pg"
      echo "ci-check: PostgreSQL server binaries: $(/usr/bin/pg_config --bindir)"
    else
      echo no > "$STATE/pg"
    fi
  fi
  [ "$(cat "$STATE/pg")" = yes ] && return 0
  if [ "${CI:-}" = true ] || [ "${ZPAY_CHECK_REQUIRE_POSTGRES:-}" = 1 ]; then
    echo "ci-check: error: PostgreSQL server binaries (initdb, postgres, psql) not found in /usr/bin/pg_config --bindir" >&2
    return 2
  fi
  echo "SKIPPED: ${TITLE[$CURRENT]}: no PostgreSQL server binaries and no way to install them here"
  echo "$CURRENT" >> "$STATE/skipped"
  return 1
}

# --- Runner -----------------------------------------------------------------

usage() { sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }

[ "$#" -gt 0 ] || usage
if [ "$1" = --list ]; then
  for group in build test postgres; do
    declare -n steps="STEPS_$group"
    for step in "${steps[@]}"; do printf '%-9s %s\n' "$group" "${TITLE[$step]}"; done
  done
  exit 0
fi

PLAN=()
for group in "$@"; do
  case "$group" in
    build|test|postgres) declare -n steps="STEPS_$group"; PLAN+=("${steps[@]}") ;;
    *) echo "ci-check: unknown group '$group' (build, test or postgres)" >&2; usage ;;
  esac
done

STATE="$(mktemp -d)"
trap 'rm -rf "$STATE"' EXIT
TIMES=()
CURRENT=""
started_all=$SECONDS
echo "ci-check: running $* at $(git rev-parse --short HEAD 2>/dev/null || echo '?') ($(nproc) CPUs)"
for CURRENT in "${PLAN[@]}"; do
  if [ "${GITHUB_ACTIONS:-}" = true ]; then
    echo "::group::${TITLE[$CURRENT]}"
  else
    echo
    echo "==> ${TITLE[$CURRENT]}"
  fi
  started=$SECONDS
  # A subshell outside any `||` or `if`, so `set -e` holds inside the step:
  # its first failing command fails it.
  set +e
  ( set -e; "$CURRENT" )
  status=$?
  set -e
  took=$((SECONDS - started))
  [ "${GITHUB_ACTIONS:-}" = true ] && echo "::endgroup::"
  if [ "$status" -ne 0 ]; then
    [ "${GITHUB_ACTIONS:-}" = true ] && echo "::error::${TITLE[$CURRENT]} failed (exit $status)"
    echo "ci-check: FAILED: ${TITLE[$CURRENT]} (exit $status, ${took}s)" >&2
    exit "$status"
  fi
  TIMES+=("$(printf '%5ss  %s' "$took" "${TITLE[$CURRENT]}")")
done

echo
echo "ci-check: passed $* in $((SECONDS - started_all))s"
printf '  %s\n' "${TIMES[@]}"
if [ -s "$STATE/skipped" ]; then
  while read -r step; do echo "  SKIPPED: ${TITLE[$step]} (no PostgreSQL here)"; done < "$STATE/skipped"
fi
