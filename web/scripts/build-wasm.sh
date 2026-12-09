#!/usr/bin/env sh
# Build crates/zid-web to WebAssembly and generate its JS glue into
# web/src/wasm/pkg (gitignored). Dockerfile.vercel does the same steps.
#
# Needs the wasm32-unknown-unknown target (`rustup target add
# wasm32-unknown-unknown`). Uses `wasm-bindgen` from PATH when it is the
# pinned version, otherwise downloads the pinned release into target/ and
# checks its SHA-256.
set -eu

WASM_BINDGEN_VERSION=0.2.108
WASM_BINDGEN_SHA256=d15d7e476feec78d0ec9edc27b8f77279ec7a3e6227756e7036e5cd2066800f4

web_dir="$(cd "$(dirname "$0")/.." && pwd)"
repo_root="$(cd "$web_dir/.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$repo_root/target}"
out_dir="$web_dir/src/wasm/pkg"

bindgen="$(command -v wasm-bindgen || true)"
if [ -z "$bindgen" ] || ! "$bindgen" --version | grep -q " $WASM_BINDGEN_VERSION\$"; then
    name="wasm-bindgen-$WASM_BINDGEN_VERSION-x86_64-unknown-linux-musl"
    tools="$target_dir/tools"
    bindgen="$tools/$name/wasm-bindgen"
    if [ ! -x "$bindgen" ]; then
        mkdir -p "$tools"
        curl -sSfL -o "$tools/$name.tar.gz" \
            "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/$WASM_BINDGEN_VERSION/$name.tar.gz"
        echo "$WASM_BINDGEN_SHA256  $tools/$name.tar.gz" | sha256sum -c -
        tar -xzf "$tools/$name.tar.gz" -C "$tools"
    fi
fi

# Host-only linker flags (such as -fuse-ld=mold) break the wasm link.
(cd "$repo_root" && RUSTFLAGS="" cargo build --locked -p zid-web \
    --target wasm32-unknown-unknown --release)

rm -rf "$out_dir"
"$bindgen" --target web --out-dir "$out_dir" \
    "$target_dir/wasm32-unknown-unknown/release/zid_web.wasm"
echo "WebAssembly module written to $out_dir"
