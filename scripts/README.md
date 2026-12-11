# Server Scripts

Helper scripts for running the zid server.

The dev and prod scripts build `zid-server` with `--features rocksdb`, so it
keeps its records in a local RocksDB directory (`DATABASE_PATH`) unless
`DATABASE_URL` points it at Postgres. RocksDB is off in a plain `cargo build`;
its first build compiles librocksdb-sys, which needs clang (libclang) and a
C++ toolchain and takes several minutes.

## Development

### Windows (PowerShell)

```powershell
# Basic dev server (auto-generates session key)
.\scripts\dev.ps1

# With persistent key (tokens survive restarts)
.\scripts\dev.ps1 -Key "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"

# Custom bind address
.\scripts\dev.ps1 -Bind "0.0.0.0:8080"

# Verbose logging
.\scripts\dev.ps1 -LogLevel "zid_server=trace,tower_http=trace"
```

### Linux/macOS

```bash
# Make executable (first time only)
chmod +x scripts/dev.sh

# Basic dev server
./scripts/dev.sh

# With persistent key
SERVICE_MASTER_KEY=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef ./scripts/dev.sh

# Custom settings
BIND_ADDRESS=0.0.0.0:8080 RUST_LOG=trace ./scripts/dev.sh
```

## Production

### Windows (PowerShell)

```powershell
# Generate a secure key first
$key = -join ((1..64) | ForEach-Object { '{0:x}' -f (Get-Random -Maximum 16) })
Write-Host "Your key: $key"

# Run production server
.\scripts\prod.ps1 -Key $key
```

### Linux/macOS

```bash
# Make executable (first time only)
chmod +x scripts/prod.sh

# Generate a secure key
export SERVICE_MASTER_KEY=$(openssl rand -hex 32)

# Run production server
./scripts/prod.sh
```

## Vercel build check

```bash
# Runs `vercel build` (CLI 68.6.0 via npx) on a copy of the working tree, no
# login needed. PASS means Vercel found Dockerfile.vercel and only stopped at
# the registry token.
./scripts/vercel-check.sh

# Mimic a Vercel project whose Root Directory is a subfolder (fails).
ROOT_DIRECTORY=crates/zid-server ./scripts/vercel-check.sh
```

## Environment Variables

| Variable | Dev Default | Prod Default | Description |
|----------|-------------|--------------|-------------|
| `RUN_MODE` | `dev` | `prod` | Runtime mode |
| `SERVICE_MASTER_KEY` | (auto-generated) | (required) | 64-char hex key |
| `BIND_ADDRESS` | `127.0.0.1:9999` | `0.0.0.0:9999` | Listen address |
| `RUST_LOG` | `debug` | `info` | Log level |
| `DATABASE_PATH` | `./data/zid.db` | `./data/zid.db` | RocksDB path (used when `DATABASE_URL` is unset; needs `--features rocksdb`) |
| `DATABASE_URL` | (unset) | (unset) | Postgres URL; when set, records go to Postgres, encrypted |

## Testing the Server

```bash
# Health check
curl http://127.0.0.1:9999/health

# Create identity (using client)
cargo run -p zid-client -- create-identity -d "Test Device"

# Create identity with PQ keys
cargo run -p zid-client -- create-identity -d "PQ Device" -k pq-hybrid
```
