#!/usr/bin/env bash
# Runs `vercel build` the way a Vercel Git deployment does: on a fresh git
# clone of one commit, with the project settings written to
# .vercel/project.json and the CI/VERCEL_* variables of Vercel's builders.
# Untracked, ignored or uncommitted files are not in the clone, as on Vercel.
#
# Without a Vercel login the build stops when it asks for a registry token
# (VERCEL_OIDC_TOKEN). The Container builder resolves the image source
# (Dockerfile.vercel) before that, so that stop counts as a pass.
#
# Usage: ./scripts/vercel-check.sh
#   REF=origin/main ./scripts/vercel-check.sh
#     tests that commit instead of HEAD (any ref of this repository).
#   REPO_URL=https://github.com/<owner>/<repo>.git REF=main ./scripts/...
#     clones from that remote instead of this repository.
#   ROOT_DIRECTORY=crates/zid-server ./scripts/vercel-check.sh
#     mimics a project whose Root Directory setting is that subfolder. It
#     fails with "Container service must specify an entrypoint", the error of
#     the hosted deploy: Vercel then reads neither vercel.json nor
#     Dockerfile.vercel, which live at the repository root.
#   FRAMEWORK=container (default) is the dashboard's Framework Preset slug.
#   VERCEL_CLI_VERSION=68.6.0 (default) picks the CLI version run through npx.

set -euo pipefail

repo_root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
repo_url="${REPO_URL:-$repo_root}"
ref="${REF:-HEAD}"
cli_version="${VERCEL_CLI_VERSION:-68.6.0}"
root_directory="${ROOT_DIRECTORY:-}"
framework="${FRAMEWORK:-container}"

work_dir="$(mktemp -d)"
trap 'rm -rf "$work_dir"' EXIT
clone_dir="$work_dir/repo"

if [ "$repo_url" = "$repo_root" ]; then
    commit="$(git -C "$repo_root" rev-parse --verify "$ref^{commit}")"
    if [ -n "$(git -C "$repo_root" status --porcelain)" ]; then
        echo "Note: uncommitted changes are not tested; only commits are cloned."
    fi
    git clone --quiet --no-local --no-checkout "$repo_root" "$clone_dir"
    git -C "$clone_dir" fetch --quiet "$repo_root" "$commit"
else
    git clone --quiet --no-checkout "$repo_url" "$clone_dir"
    commit="$(git -C "$clone_dir" rev-parse --verify "origin/$ref^{commit}" \
        2>/dev/null || git -C "$clone_dir" rev-parse --verify "$ref^{commit}")"
fi
git -C "$clone_dir" checkout --quiet --detach "$commit"

json_string_or_null() {
    if [ -n "$1" ]; then printf '"%s"' "$1"; else printf 'null'; fi
}

mkdir -p "$clone_dir/.vercel"
cat > "$clone_dir/.vercel/project.json" <<EOF
{"projectId":"prj_local_check","orgId":"team_local_check","settings":{"framework":$(json_string_or_null "$framework"),"rootDirectory":$(json_string_or_null "$root_directory"),"buildCommand":null,"installCommand":null,"outputDirectory":null}}
EOF

echo "Running vercel@$cli_version build on a clone of $commit"
echo "  Root Directory: ${root_directory:-<empty, repository root>}"
echo "  Framework Preset: ${framework:-<none>}"
set +e
output="$(cd "$clone_dir" && env -u VERCEL_OIDC_TOKEN -u VERCEL_TOKEN \
    CI=1 \
    VERCEL_BUILD_IMAGE=local-check \
    VERCEL_ENV=production \
    VERCEL_TARGET_ENV=production \
    VERCEL_GIT_PROVIDER=github \
    VERCEL_GIT_COMMIT_REF="$ref" \
    VERCEL_GIT_COMMIT_SHA="$commit" \
    npx --yes "vercel@$cli_version" build --yes 2>&1)"
set -e
echo "$output"

if echo "$output" | grep -q "must specify an entrypoint"; then
    echo "FAIL: no Dockerfile.vercel in the Root Directory. Clear the Root"
    echo "Directory setting so Vercel builds from the repository root."
    exit 1
fi
if echo "$output" | grep -q "Missing VERCEL_OIDC_TOKEN"; then
    echo "PASS: Vercel resolved the image source from Dockerfile.vercel."
    exit 0
fi
echo "FAIL: vercel build stopped before resolving the image source."
exit 1
