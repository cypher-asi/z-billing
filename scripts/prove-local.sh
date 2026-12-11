#!/usr/bin/env bash
# Prove zid-server end to end on this machine, against a throwaway Postgres.
#
# Starts a disposable Postgres container and a zid-server configured like the
# Vercel deployment (RUN_MODE=prod, Postgres only, random SERVICE_MASTER_KEY,
# CLIENT_IP_HEADER=x-vercel-forwarded-for, CRON_SECRET set, one admin identity
# in ADMIN_IDENTITY_IDS), runs ./scripts/prove-zid-server.sh against it, then
# removes everything. Never touches a real deployment or database.
#
# Usage:
#   ./scripts/prove-local.sh
# Options (env):
#   ZID_SERVER_FROM=binary  (default) cargo build of zid-server with the same
#                           flags as Dockerfile.vercel
#   ZID_SERVER_FROM=docker  build and run the Dockerfile.vercel image itself
#                           (the build clones the `zid` git dependency inside
#                           Docker, so it needs git access to that repository)
#   ZID_STORAGE=postgres    (default) throwaway Postgres container, as on Vercel
#   ZID_STORAGE=rocksdb     no Postgres: STORAGE_BACKEND=rocksdb in a temporary
#                           directory, with a `--features rocksdb` build
#                           (binary mode only; the Vercel image has no RocksDB)
#   POSTGRES_IMAGE=postgres:16-alpine
#   KEEP=1                  leave the containers and server log for inspection
#   FAKE_OAUTH=0            no fake Google OAuth client (default 1, see below)
# Requires: docker, cargo, curl.

set -euo pipefail

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$repo_root"

mode="${ZID_SERVER_FROM:-binary}"
storage="${ZID_STORAGE:-postgres}"
pg_image="${POSTGRES_IMAGE:-postgres:16-alpine}"
run_tag="zauth-proof-$$"
network="$run_tag-net"
pg_name="$run_tag-pg"
server_name="$run_tag-server"
pg_password="$(openssl rand -hex 16)"
master_key="$(openssl rand -hex 32)"
cron_secret="$(openssl rand -hex 16)"
# The proof registers this identity and uses it for the admin checks.
admin_identity_id="$(python3 -c 'import uuid; print(uuid.uuid4())')"
log_file="$(mktemp -t zauth-proof-server.XXXXXX.log)"
data_dir=""
server_pid=""

cleanup() {
    if [ -n "$server_pid" ]; then kill "$server_pid" 2>/dev/null || true; fi
    if [ "${KEEP:-0}" = "1" ]; then
        echo "KEEP=1: left $pg_name, $server_name, $network; server log $log_file${data_dir:+; data $data_dir}"
        return
    fi
    docker rm -f "$server_name" "$pg_name" >/dev/null 2>&1 || true
    docker network rm "$network" >/dev/null 2>&1 || true
    rm -f "$log_file"
    if [ -n "$data_dir" ]; then rm -rf "$data_dir"; fi
}
trap cleanup EXIT

free_port() {
    python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])'
}

wait_for() {
    local what="$1" check="$2"
    for _ in $(seq 1 60); do
        if eval "$check" >/dev/null 2>&1; then return 0; fi
        sleep 1
    done
    echo "timed out waiting for $what" >&2
    return 1
}

start_postgres() {
    echo "Starting throwaway Postgres ($pg_image)..."
    docker network create "$network" >/dev/null
    pg_port="$(free_port)"
    docker run -d --name "$pg_name" --network "$network" \
        -e POSTGRES_PASSWORD="$pg_password" -e POSTGRES_DB=zid \
        -p "127.0.0.1:$pg_port:5432" "$pg_image" >/dev/null
    wait_for "Postgres" "docker exec $pg_name pg_isready -U postgres -d zid"
}

server_env() {
    # Mirrors the ENV block of Dockerfile.vercel plus the Vercel project vars.
    # A fake Google OAuth client lets the proof check sign-in/link initiation
    # (authorization URL); no request ever reaches Google. Set
    # FAKE_OAUTH=0 to run with no OAuth provider, as on an unconfigured deploy.
    cat <<ENV
RUN_MODE=prod
SERVICE_MASTER_KEY=$master_key
ADMIN_IDENTITY_IDS=$admin_identity_id
WEBHOOK_ALLOW_HTTP_LOOPBACK=true
CLIENT_IP_HEADER=x-vercel-forwarded-for
CRON_SECRET=$cron_secret
RUST_LOG=zid_server=info,tower_http=info
ENV
    if [ "${FAKE_OAUTH:-1}" = "1" ]; then
        cat <<ENV
OAUTH_GOOGLE_CLIENT_ID=zauth-proof-fake-client.apps.googleusercontent.com
OAUTH_GOOGLE_CLIENT_SECRET=zauth-proof-fake-secret
OAUTH_GOOGLE_REDIRECT_URI=http://localhost:3000/auth/callback/google
ENV
    fi
}

start_server_binary() {
    echo "Building zid-server like Dockerfile.vercel (--no-default-features)..."
    if ! cargo build --release --locked -p zid-server --no-default-features >"$log_file" 2>&1; then
        cat "$log_file" >&2
        exit 2
    fi
    server_port="$(free_port)"
    env $(server_env | xargs) \
        BIND_ADDRESS="127.0.0.1:$server_port" \
        DATABASE_URL="postgres://postgres:$pg_password@127.0.0.1:$pg_port/zid?sslmode=disable" \
        "$repo_root/target/release/zid-server" >"$log_file" 2>&1 &
    server_pid=$!
}

start_server_docker() {
    echo "Building the Dockerfile.vercel image..."
    docker build -q -f Dockerfile.vercel -t "$run_tag-image" . >/dev/null
    server_port="$(free_port)"
    # The server reaches Postgres by container name, not loopback, so it
    # would force sslmode=verify-full; this throwaway Postgres has no TLS.
    # DATABASE_ALLOW_PLAINTEXT_HOST is the server's explicit opt-out for
    # exactly that one host (see crates/zid-server/src/database_config.rs).
    docker run -d --name "$server_name" --network "$network" \
        --env-file <(server_env) \
        -e DATABASE_URL="postgres://postgres:$pg_password@$pg_name:5432/zid?sslmode=disable" \
        -e DATABASE_ALLOW_PLAINTEXT_HOST="$pg_name" \
        -p "127.0.0.1:$server_port:8080" "$run_tag-image" >/dev/null
}

start_server_rocksdb() {
    echo "Building zid-server with --features rocksdb..."
    if ! cargo build --release --locked -p zid-server --features rocksdb >"$log_file" 2>&1; then
        cat "$log_file" >&2
        exit 2
    fi
    data_dir="$(mktemp -d -t zauth-proof-rocksdb.XXXXXX)"
    server_port="$(free_port)"
    env $(server_env | xargs) \
        BIND_ADDRESS="127.0.0.1:$server_port" \
        STORAGE_BACKEND=rocksdb \
        DATABASE_PATH="$data_dir/zid.db" \
        "$repo_root/target/release/zid-server" >"$log_file" 2>&1 &
    server_pid=$!
}

case "$storage:$mode" in
    postgres:binary) start_postgres; start_server_binary ;;
    postgres:docker) start_postgres; start_server_docker ;;
    rocksdb:binary) start_server_rocksdb ;;
    rocksdb:*) echo "ZID_STORAGE=rocksdb needs ZID_SERVER_FROM=binary" >&2; exit 2 ;;
    *) echo "ZID_STORAGE must be postgres or rocksdb, ZID_SERVER_FROM binary or docker" >&2; exit 2 ;;
esac
base_url="http://127.0.0.1:$server_port"
if ! wait_for "zid-server" "curl -fsS $base_url/ready"; then
    [ "$mode" = docker ] && docker logs "$server_name" >"$log_file" 2>&1
    tail -n 40 "$log_file" >&2
    exit 1
fi
echo "zid-server ($mode, $storage) is ready at $base_url"

status=0
# A binary server shares this machine's loopback, so the proof can run a
# webhook sink there; a container cannot reach it.
webhook_sink=0
[ "$mode" = binary ] && webhook_sink=1
CRON_SECRET="$cron_secret" ZID_PROVE_ADMIN_IDENTITY_ID="$admin_identity_id" \
    ZID_PROVE_WEBHOOK_SINK="$webhook_sink" \
    "$repo_root/scripts/prove-zid-server.sh" "$base_url" || status=$?
if [ "$status" -ne 0 ]; then
    [ "$mode" = docker ] && docker logs "$server_name" >"$log_file" 2>&1
    echo "--- last server log lines ---"
    grep -iE "error|warn" "$log_file" | tail -n 20 || true
fi
exit "$status"
