#!/usr/bin/env bash
# Build the Vercel production output locally (`vercel build --prod`) and check
# it before anything is uploaded. `deploy-production` in .github/workflows/ci.yml
# then ships it with `vercel deploy --prebuilt --prod`, so Vercel runs no build
# step and the project's Ignored Build Step setting cannot cancel the release.
#
# Needs: the Vercel CLI (VERCEL_CLI, default `vercel`), rustup with a stable
# toolchain, cargo-zigbuild and zig on PATH, objdump, python3, node. It needs
# no Vercel token and pulls no project environment variables: the billing
# function reads its settings at runtime, so the build uses fixed project
# settings written here instead of `vercel pull`.
#
# The operator console shell is built first with `node build.mjs` in
# operator-app/ (plain Node, vendored integrity-checked React, no package
# manager and no install step). Only its page and nine allowlisted assets are
# staged into vercel-static/operator/, under one content-addressed version
# directory; vercel.json serves exactly those and routes everything else,
# /operator/api/* included, to the billing function.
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

for tool in "$vercel_cli" cargo cargo-zigbuild objdump python3 node; do
  command -v "$tool" >/dev/null 2>&1 || fail "$tool not found on PATH"
done
if ! command -v zig >/dev/null 2>&1 && ! python3 -m ziglang version >/dev/null 2>&1; then
  fail "zig not found (install zig, or the ziglang Python package)"
fi

# Operator console shell: build it from a clean dist/, then stage only
# index.html and the nine allowlisted assets (five scripts and styles, four
# Inter fonts). Each React LICENSE is appended
# to its bundle as a preserved /*! */ comment, symlinks are refused, and the
# set is fingerprinted with one SHA-256 version directory (the SHA-256 of a
# sha256sum-style manifest of the nine files, sorted by name;
# tests/operator_packaging.py recomputes it). index.html is rewritten from
# /operator/assets/<file> to /operator/assets/<version>/<file>. Nothing else
# from operator-app/ (sources, tests, dev servers) is copied.
[ -f operator-app/build.mjs ] || fail "operator-app/build.mjs missing"
(cd operator-app && rm -rf dist && node build.mjs)
rm -rf vercel-static/operator
operator_version="$(python3 - operator-app/dist vercel-static/operator <<'PY'
import hashlib, os, pathlib, re, stat, sys
dist, dest = map(pathlib.Path, sys.argv[1:3])
ASSETS = ('api.js', 'app.js', 'inter-latin-400-normal.woff2', 'inter-latin-500-normal.woff2', 'inter-latin-600-normal.woff2', 'inter-latin-700-normal.woff2',
          'react-dom.production.min.js', 'react.production.min.js', 'style.css')
LICENSES = {'react.production.min.js': 'react.LICENSE', 'react-dom.production.min.js': 'react-dom.LICENSE'}
PREFIX = '/operator/assets/'

def fail(message):
    sys.exit(f'error: {message}')

def require_dir(path):
    try:
        mode = os.lstat(path).st_mode
    except FileNotFoundError:
        fail(f'{path} missing; operator-app/build.mjs did not write it')
    if stat.S_ISLNK(mode) or not stat.S_ISDIR(mode):
        fail(f'{path} is not a plain directory (symlinks are refused)')

def read_regular(path):
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    except FileNotFoundError:
        fail(f'{path} missing; operator-app/build.mjs did not write it')
    except OSError as error:
        fail(f'{path} cannot be read without following a symlink: {error}')
    with os.fdopen(fd, 'rb') as handle:
        if not stat.S_ISREG(os.fstat(handle.fileno()).st_mode):
            fail(f'{path} is not a regular file')
        return handle.read()

require_dir(dist)
require_dir(dist / 'assets')
files = {}
for name in ASSETS:
    body = read_regular(dist / 'assets' / name)
    if name in LICENSES:
        notice = read_regular(dist / 'assets' / LICENSES[name]).decode('utf-8').strip()
        if not notice:
            fail(f'{LICENSES[name]} is empty')
        notice = notice.replace('*/', '*\\/')
        body = body.rstrip(b'\n') + b'\n/*! ' + notice.encode('utf-8') + b' */\n'
    files[name] = body

manifest = ''.join(f'{hashlib.sha256(files[name]).hexdigest()}  {name}\n' for name in sorted(files))
version = hashlib.sha256(manifest.encode('ascii')).hexdigest()

html = read_regular(dist / 'index.html').decode('utf-8')
if PREFIX not in html:
    fail(f'index.html references nothing under {PREFIX}')
if re.search(re.escape(PREFIX) + r'[a-f0-9]{64}/', html):
    fail('index.html already references versioned assets')
html = html.replace(PREFIX, f'{PREFIX}{version}/')

require_dir(dest.parent)
if os.path.lexists(dest):
    fail(f'{dest} still exists')
(dest / 'assets' / version).mkdir(parents=True)
outputs = {dest / 'index.html': html.encode('utf-8')}
outputs.update({dest / 'assets' / version / name: body for name, body in files.items()})
for path, body in outputs.items():
    with open(path, 'xb') as handle:
        handle.write(body)
    os.chmod(path, 0o644)
print(f'operator shell: {dest}/index.html, assets/{version}/ ({len(files)} files)', file=sys.stderr)
print(version)
PY
)"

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

# The commit GET /health reports (`commit`), compiled into the binary from
# ZPAY_GIT_COMMIT. Defaults to the checked-out commit, which in CI is the
# commit under test; scripts/check-deploy-drift.py compares it with the newest
# green commit on main. A full 40-character SHA is required.
commit="${ZPAY_GIT_COMMIT:-}"
if [ -z "$commit" ]; then
  commit="$(git rev-parse --verify 'HEAD^{commit}' 2>/dev/null)" ||
    fail "cannot read the current commit; build from a git checkout or set ZPAY_GIT_COMMIT to its full SHA"
fi
commit="$(printf '%s' "$commit" | tr 'A-F' 'a-f')"
[[ "$commit" =~ ^[0-9a-f]{40}$ ]] || fail "ZPAY_GIT_COMMIT must be a full 40-character commit SHA, got '$commit'"
echo "commit: $commit"

# The build must not see deploy credentials or link to the real project.
env -u VERCEL_TOKEN -u VERCEL_ORG_ID -u VERCEL_PROJECT_ID \
  VERCEL_TELEMETRY_DISABLED=1 ZPAY_GIT_COMMIT="$commit" \
  "$vercel_cli" build --prod --yes

out=.vercel/output
func="$out/functions/api/billing.func"
[ -f "$out/builds.json" ] || fail "$out/builds.json missing; vercel build did not finish"
[ -f "$func/.vc-config.json" ] || fail "$func/.vc-config.json missing; api/billing was not built"

python3 - "$out" "$func" "$operator_version" <<'PY'
import json, os, pathlib, shutil, sys
out, func = map(pathlib.Path, sys.argv[1:3])
operator_version = sys.argv[3]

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

# Static output holds only .gitkeep and the staged operator shell: its page
# and the nine fingerprinted assets, so no source or build files are served.
static = out / 'static'
expected = {'operator/index.html'} | {
    f'operator/assets/{operator_version}/{name}'
    for name in ('api.js', 'app.js', 'inter-latin-400-normal.woff2', 'inter-latin-500-normal.woff2', 'inter-latin-600-normal.woff2', 'inter-latin-700-normal.woff2',
                 'react-dom.production.min.js', 'react.production.min.js', 'style.css')
}
found = set()
if static.exists():
    for path in static.rglob('*'):
        relative = str(path.relative_to(static))
        if path.is_symlink():
            fail(f'static output contains a symlink: {relative}')
        if path.is_file() and relative != '.gitkeep':
            found.add(relative)
if found != expected:
    fail(f'unexpected static files: {sorted(found - expected)}; missing: {sorted(expected - found)}')
print(f"function: {func}/executable ({vc['runtime']}, {vc.get('architecture', 'x86_64')})")
PY

# Follows the shell's references through vercel.json and checks every one
# reaches an allowlisted fingerprinted asset with no inline script, external
# URL, fixture marker or secret.
python3 tests/operator_packaging.py --static "$out/static"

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

# /health must report the commit; a builder that dropped ZPAY_GIT_COMMIT on
# the way to cargo would leave it null in production.
grep -q --fixed-strings "$commit" "$binary" ||
  fail "$binary does not contain commit $commit; ZPAY_GIT_COMMIT did not reach the Rust build"
echo "commit: $commit compiled into $binary"
echo "prebuilt output ready in $out"
