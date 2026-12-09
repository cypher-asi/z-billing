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
#     fails with "Container service must specify an entrypoint" (or
#     MISSING_SERVICES under the Services preset), the error of the hosted
#     deploy: Vercel then reads neither vercel.json nor Dockerfile.vercel,
#     which live at the repository root.
#   FRAMEWORK="services container rust axum none" (default) lists the
#     dashboard Framework Preset slugs to build with, one build each; "none"
#     means no preset. The import dialog's Services option sets "services";
#     the vercel.json services block must win over every other preset too.
#   VERCEL_CLI_VERSION=68.9.0 (default) picks the CLI version run through npx.

set -euo pipefail

repo_root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
repo_url="${REPO_URL:-$repo_root}"
ref="${REF:-HEAD}"
cli_version="${VERCEL_CLI_VERSION:-68.9.0}"
root_directory="${ROOT_DIRECTORY:-}"
frameworks="${FRAMEWORK:-services container rust axum none}"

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

# Runs `vercel build` with one Framework Preset; returns 0 on a pass.
check_preset() {
    local preset="$1" output
    [ "$preset" = "none" ] && preset=""
    rm -rf "$clone_dir/.vercel"
    mkdir -p "$clone_dir/.vercel"
    cat > "$clone_dir/.vercel/project.json" <<JSON
{"projectId":"prj_local_check","orgId":"team_local_check","settings":{"framework":$(json_string_or_null "$preset"),"rootDirectory":$(json_string_or_null "$root_directory"),"buildCommand":null,"installCommand":null,"outputDirectory":null}}
JSON
    echo
    echo "Running vercel@$cli_version build on a clone of $commit"
    echo "  Root Directory: ${root_directory:-<empty, repository root>}"
    echo "  Framework Preset: ${preset:-<none>}"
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

    if echo "$output" | grep -q "must specify an entrypoint\|MISSING_SERVICES"; then
        echo "FAIL: no vercel.json services or Dockerfile.vercel in the Root"
        echo "Directory. Clear the Root Directory setting so Vercel builds from"
        echo "the repository root."
        return 1
    fi
    if echo "$output" | grep -q "Missing VERCEL_OIDC_TOKEN"; then
        echo "PASS: Vercel resolved the image source from Dockerfile.vercel."
        return 0
    fi
    echo "FAIL: vercel build stopped before resolving the image source."
    return 1
}

failed=""
for preset in $frameworks; do
    check_preset "$preset" || failed="$failed $preset"
done
echo
if [ -n "$failed" ]; then
    echo "FAIL for Framework Preset(s):$failed"
    exit 1
fi
echo "PASS for Framework Preset(s): $frameworks"
