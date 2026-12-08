#!/usr/bin/env bash
# Install the tools scripts/build-vercel-prebuilt.sh needs, at pinned versions,
# into one directory: the Vercel CLI (npm) and cargo-zigbuild with zig (pip,
# hash-checked against scripts/vercel-build-tools.txt). Rust itself comes from
# rustup. Nothing is installed system-wide.
#
# Usage: scripts/install-vercel-build-tools.sh <dir> [--cli-only]
# --cli-only installs just the Vercel CLI (enough to deploy prebuilt output).
# Prints the bin directories to put on PATH; under GitHub Actions it also adds
# them to $GITHUB_PATH and sets VERCEL_CLI in $GITHUB_ENV.
set -euo pipefail

VERCEL_CLI_VERSION=68.7.0

usage="usage: $0 <dir> [--cli-only]"
dir="${1:?$usage}"
case "${2:-}" in
  '') cli_only=false ;;
  --cli-only) cli_only=true ;;
  *) echo "$usage" >&2; exit 2 ;;
esac
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$dir"
dir="$(cd "$dir" && pwd)"

npm install --no-save --no-audit --no-fund --prefix "$dir/vercel-cli" "vercel@$VERCEL_CLI_VERSION" >&2
cli_bin="$dir/vercel-cli/node_modules/.bin"
"$cli_bin/vercel" --version >&2
bins=("$cli_bin")

if [ "$cli_only" = false ]; then
  python3 -m venv "$dir/zig"
  "$dir/zig/bin/pip" install --quiet --disable-pip-version-check --require-hashes --only-binary=:all: \
    -r "$root/scripts/vercel-build-tools.txt" >&2
  zig_bin="$dir/zig/bin"
  "$zig_bin/cargo-zigbuild" --version >&2
  "$zig_bin/python" -m ziglang version >&2
  bins+=("$zig_bin")
fi

if [ -n "${GITHUB_PATH:-}" ]; then
  printf '%s\n' "${bins[@]}" >> "$GITHUB_PATH"
fi
if [ -n "${GITHUB_ENV:-}" ]; then
  echo "VERCEL_CLI=$cli_bin/vercel" >> "$GITHUB_ENV"
fi
printf '%s\n' "${bins[@]}"
