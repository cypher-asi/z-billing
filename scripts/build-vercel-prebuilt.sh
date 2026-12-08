#!/usr/bin/env bash
# Build the Vercel production output locally (`vercel build --prod`) and check
# it before anything is uploaded. `deploy-production` in .github/workflows/ci.yml
# then ships it with `vercel deploy --prebuilt --prod`, so Vercel runs no build
# step and the project's Ignored Build Step setting cannot cancel the release.
#
# Needs: the Vercel CLI (VERCEL_CLI, default `vercel`), rustup with a stable
# toolchain, cargo-zigbuild and zig on PATH, objdump, python3. It needs no
# Vercel token and pulls no project environment variables: the billing
# function reads its settings at runtime, so the build uses fixed project
# settings written here instead of `vercel pull`.
#
# @vercel/rust cross-compiles prebuilt builds with
# `cargo zigbuild --target x86_64-unknown-linux-gnu --release`, so the
# binary links against zig's glibc stubs instead of the runner's newer glibc.
# The check below fails if it still needs a glibc newer than MAX_GLIBC
# (default 2.34, Amazon Linux 2023, the image Vercel builds Rust functions on).
#
# Usage: scripts/build-vercel-prebuilt.sh   (from anywhere; writes .vercel/)
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"
vercel_cli="${VERCEL_CLI:-vercel}"
max_glibc="${MAX_GLIBC:-2.34}"

fail() {
  echo "error: $*" >&2
  exit 1
}

for tool in "$vercel_cli" cargo cargo-zigbuild objdump python3; do
  command -v "$tool" >/dev/null 2>&1 || fail "$tool not found on PATH"
done
if ! command -v zig >/dev/null 2>&1 && ! python3 -m ziglang version >/dev/null 2>&1; then
  fail "zig not found (install zig, or the ziglang Python package)"
fi

# Fixed project settings: no framework, repository root, every build setting
# taken from vercel.json. The IDs are placeholders; the deploy step links the
# real project from VERCEL_ORG_ID and VERCEL_PROJECT_ID and removes this file.
rm -rf .vercel
mkdir -p .vercel
cat > .vercel/project.json <<'JSON'
{
  "projectId": "prj_prebuilt_placeholder",
  "orgId": "team_prebuilt_placeholder",
  "settings": {
    "framework": null,
    "rootDirectory": null,
    "buildCommand": null,
    "installCommand": null,
    "outputDirectory": null,
    "devCommand": null
  }
}
JSON

# The build must not see deploy credentials or link to the real project.
env -u VERCEL_TOKEN -u VERCEL_ORG_ID -u VERCEL_PROJECT_ID \
  VERCEL_TELEMETRY_DISABLED=1 \
  "$vercel_cli" build --prod --yes

out=.vercel/output
func="$out/functions/api/billing.func"
[ -f "$out/builds.json" ] || fail "$out/builds.json missing; vercel build did not finish"
[ -f "$func/.vc-config.json" ] || fail "$func/.vc-config.json missing; api/billing was not built"

python3 - "$out" "$func" <<'PY'
import json, os, pathlib, shutil, sys
out, func = map(pathlib.Path, sys.argv[1:3])

def fail(message):
    sys.exit(f'error: {message}')

builds = json.loads((out / 'builds.json').read_text())
if builds.get('target') != 'production':
    fail(f"builds.json target is {builds.get('target')!r}, not 'production'")

# @vercel/rust points the function at target/<triple>/release/billing through
# `filePathMap` instead of copying it. Copy each mapped file into the .func
# directory (the plain Build Output API layout), so the upload is
# self-contained and does not depend on .vercelignore, which excludes target/.
config_path = func / '.vc-config.json'
vc = json.loads(config_path.read_text())
for bundle_path, source_path in (vc.pop('filePathMap', None) or {}).items():
    source = pathlib.Path(source_path)
    target = func / bundle_path
    if not source.is_file():
        fail(f'{source} (filePathMap entry for {bundle_path}) is missing')
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, target)
config_path.write_text(json.dumps(vc, indent=2) + '\n')
if vc.get('runtime') != 'executable' or vc.get('handler') != 'executable':
    fail(f'unexpected function config: {vc}')
if vc.get('architecture', 'x86_64') != 'x86_64':
    fail(f"function architecture is {vc.get('architecture')!r}, expected x86_64")
if not (func / 'executable').is_file() or not os.access(func / 'executable', os.X_OK):
    fail(f'{func}/executable is missing or not executable')

config = json.loads((out / 'config.json').read_text())
dests = [route.get('dest') for route in config.get('routes', []) if isinstance(route, dict)]
if '/api/billing' not in dests:
    fail(f'config.json has no route to /api/billing: {dests}')

# Static output must stay empty (vercel-static holds only .gitkeep), so no
# source or build files are ever served.
static = out / 'static'
extra = sorted(str(p.relative_to(static)) for p in static.rglob('*') if p.is_file() and p.name != '.gitkeep') if static.exists() else []
if extra:
    fail(f'unexpected static files: {extra}')
print(f"function: {func}/executable ({vc['runtime']}, {vc.get('architecture', 'x86_64')})")
PY

binary="$func/executable"
header="$(objdump -f "$binary")" || fail "objdump could not read $binary"
case "$header" in
  *elf64-x86-64*) ;;
  *) fail "$binary is not an x86-64 ELF executable" ;;
esac
needed="$(objdump -T "$binary" | grep -o 'GLIBC_[0-9][0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -n 1)"
[ -n "$needed" ] || fail "no GLIBC symbol versions found in $binary"
newest="$(printf '%s\n%s\n' "$needed" "$max_glibc" | sort -V | tail -n 1)"
if [ "$newest" != "$max_glibc" ]; then
  fail "$binary needs glibc $needed; Vercel's runtime is checked against $max_glibc"
fi
echo "glibc: needs at most $needed (limit $max_glibc)"
echo "prebuilt output ready in $out"
