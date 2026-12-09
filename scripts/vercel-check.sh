#!/usr/bin/env bash
# Checks that Vercel resolves the zid-server image source (Dockerfile.vercel)
# by running `vercel build` on a copy of the working tree, without credentials.
#
# Without a Vercel login the build stops when it asks for a registry token
# (VERCEL_OIDC_TOKEN). Reaching that point means the Container preset found
# Dockerfile.vercel, so that stop counts as a pass.
#
# Usage: ./scripts/vercel-check.sh
#   ROOT_DIRECTORY=crates/zid-server ./scripts/vercel-check.sh
#     mimics a Vercel project whose Root Directory is that subfolder; it fails
#     with "Container service must specify an entrypoint".
#   VERCEL_CLI_VERSION=68.6.0 (default) picks the CLI version run through npx.

set -euo pipefail

repo_root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
cli_version="${VERCEL_CLI_VERSION:-68.6.0}"
root_directory="${ROOT_DIRECTORY:-}"

work_dir="$(mktemp -d)"
trap 'rm -rf "$work_dir"' EXIT

# Tracked and untracked files that git does not ignore: what a push would send.
git -C "$repo_root" ls-files -co --exclude-standard -z \
    | (cd "$repo_root" && tar --null -T - -cf -) \
    | tar -xf - -C "$work_dir"

mkdir -p "$work_dir/.vercel"
if [ -n "$root_directory" ]; then
    root_json="\"$root_directory\""
else
    root_json="null"
fi
cat > "$work_dir/.vercel/project.json" <<EOF
{"projectId":"prj_local_check","orgId":"team_local_check","settings":{"framework":"container","rootDirectory":$root_json}}
EOF

echo "Running vercel@$cli_version build (Root Directory: ${root_directory:-repo root})"
set +e
output="$(cd "$work_dir" && env -u VERCEL_OIDC_TOKEN -u VERCEL_TOKEN \
    npx --yes "vercel@$cli_version" build --yes 2>&1)"
set -e
echo "$output"

if echo "$output" | grep -q "must specify an entrypoint"; then
    echo "FAIL: Vercel found no Dockerfile.vercel in the Root Directory."
    exit 1
fi
if echo "$output" | grep -q "Missing VERCEL_OIDC_TOKEN"; then
    echo "PASS: Vercel resolved the image source from Dockerfile.vercel."
    exit 0
fi
echo "FAIL: vercel build stopped before resolving the image source."
exit 1
