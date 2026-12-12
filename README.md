# zid

A cryptographic identity and authentication service with client-controlled roots.

## Table of Contents

- [Quantum-Resistant Cryptography](#quantum-resistant-cryptography)
- [Overview](#overview)
  - [Core Principles](#core-principles)
  - [Open Source & Self-Hosting](#open-source--self-hosting)
- [How the System Works](#how-the-system-works)
  - [The Neural Key](#the-neural-key)
  - [Key Hierarchy](#key-hierarchy)
  - [Machine Keys](#machine-keys)
  - [Identity Lifecycle](#identity-lifecycle)
  - [Namespaces](#namespaces)
  - [Policy Engine](#policy-engine)
  - [Challenge-Response Authentication](#challenge-response-authentication)
  - [Session and Token Management](#session-and-token-management)
  - [Recovery via Shamir Secret Sharing](#recovery-via-shamir-secret-sharing)
- [Authentication Methods](#authentication-methods)
- [Architecture](#architecture)
- [Getting Started](#getting-started)
  - [Prerequisites](#prerequisites)
  - [Building](#building)
  - [Running the Server](#running-the-server)
  - [Configuration](#configuration)
  - [Using the CLI Client](#using-the-cli-client)
  - [Machine Management](#machine-management)
  - [Neural Key Recovery](#neural-key-recovery)
  - [Testing](#testing)
  - [Test Coverage](#test-coverage)
- [API Reference](#api-reference)
- [Decentralized Identifiers (DIDs)](#decentralized-identifiers-dids)
- [Cryptographic Standards](#cryptographic-standards)
- [Security Properties](#security-properties)
- [Security Auditing](#security-auditing)
- [Integrating with Your Application](#integrating-with-your-application)
- [Project Status](#project-status)
- [Contributing](#contributing)
- [License](#license)

## Quantum-Resistant Cryptography

zid supports **post-quantum cryptography** via PQ-Hybrid key derivation, protecting against future quantum computing threats while maintaining backward compatibility.

### Keys Derivable from Neural Key

All keys are deterministically derived from a single 32-byte Neural Key using HKDF-SHA256 with domain separation:

```
Neural Key (32 bytes, client-only)
│
├── Identity Signing Key (Ed25519)
│   Purpose: Signs machine enrollments, key rotations, recovery operations
│
└── Machine Key [per device, per epoch] (PQ-Hybrid)
    │
    ├── Classical Keys
    │   ├── Signing Key (Ed25519, 32 B)
    │   └── Encryption Key (X25519, 32 B)
    │
    └── Post-Quantum Keys
        ├── PQ Signing Key (ML-DSA-65, 1,952 B) — FIPS 204
        └── PQ Encryption Key (ML-KEM-768, 1,184 B) — FIPS 203
```

### Post-Quantum Algorithm Sizes

| Algorithm | Standard | Public Key | Signature/Ciphertext |
|-----------|----------|------------|---------------------|
| Ed25519 | RFC 8032 | 32 B | 64 B |
| X25519 | RFC 7748 | 32 B | 32 B |
| ML-DSA-65 | FIPS 204 | 1,952 B | 3,309 B |
| ML-KEM-768 | FIPS 203 | 1,184 B | 1,088 B |

See [Quantum Considerations](docs/encryption/quantum.md) for threat analysis and migration strategy.

---

## Documentation

| Document | Description |
|----------|-------------|
| [Specification v0.1.1](docs/spec/v0.1.1/README.md) | Comprehensive system specification with architecture diagrams |
| [API Documentation](docs/api/README.md) | REST API overview, authentication, and quick start |
| [API v1 Reference](docs/api/v1-reference.md) | Complete endpoint documentation |
| [API Errors](docs/api/errors.md) | Error codes and troubleshooting |
| [CLI Client Reference](crates/zid-client/REFERENCE.md) | Complete CLI command reference |
| [Encryption Comparison](docs/encryption/comparison.md) | Cryptographic algorithm comparison |
| [Quantum Considerations](docs/encryption/quantum.md) | Post-quantum cryptography notes |

### Specification Deep Dives

For detailed technical specifications of each component:

| Spec | Crate | Description |
|------|-------|-------------|
| [System Overview](docs/spec/v0.1.1/00-system-overview.md) | — | Architecture, dependency graph, security model |
| [Crypto Primitives](docs/spec/v0.1.1/01-crypto.md) | `zid-crypto` | Key derivation, encryption, signatures, Shamir, DIDs |
| [Storage](docs/spec/v0.1.1/02-storage.md) | `zid-storage` | Storage abstraction and 35 column families |
| [Policy Engine](docs/spec/v0.1.1/03-policy.md) | `zid-policy` | Rate limiting, reputation, authorization |
| [Identity Core](docs/spec/v0.1.1/04-identity-core.md) | `zid-identity-core` | Identities, machines, namespaces, ceremonies |
| [Sessions](docs/spec/v0.1.1/05-sessions.md) | `zid-sessions` | JWT issuance, refresh tokens, introspection |
| [Integrations](docs/spec/v0.1.1/06-integrations.md) | `zid-integrations` | mTLS auth, SSE streaming, webhooks |
| [Auth Methods](docs/spec/v0.1.1/07-methods.md) | `zid-methods` | Machine, email, OAuth, wallet |
| [Server](docs/spec/v0.1.1/08-server.md) | `zid-server` | HTTP API endpoints and middleware |
| [Client](docs/spec/v0.1.1/09-client.md) | `zid-client` | CLI commands and workflows |
| [Crypto Primitives Deep Dive](docs/spec/v0.1.1/10-crypto-primitives.md) | — | Algorithms and binary formats |

## Overview

zid is a modular authentication system built on the principle that cryptographic root material should never leave client devices. The server operates in a zero-trust model where it cannot decrypt, sign, or impersonate users without their active participation.

### Core Principles

1. **Client-Controlled Cryptography**: The root secret (Neural Key) is generated and stored exclusively on client devices
2. **Hierarchical Key Derivation**: All keys are deterministically derived from the Neural Key using HKDF-SHA256
3. **Per-Device Operations**: Daily authentication uses Machine Keys, not root material
4. **Threshold Recovery**: Account recovery via 3-of-5 Neural Shards using Shamir Secret Sharing
5. **Protocol Agnostic**: Multiple authentication methods (cryptographic, email, OAuth, blockchain wallets)

### Open Source & Self-Hosting

zid is fully open source. Cypher operates the main authentication server at **https://auth.zero.tech** for public use, but anyone can run their own zid server. The system is designed to be self-hosted with no vendor lock-in—your cryptographic keys remain under your control regardless of which server you use.

A self-hosted server stores its records in Postgres (`DATABASE_URL`) or, on a single node, in a local RocksDB directory. RocksDB is an opt-in build feature: build with `cargo build --release -p zid-server --features rocksdb` (see [Building](#building)).

### Identity Tiers

zid supports two identity tiers to accommodate different security requirements and onboarding flows:

| Tier | ISK Source | Shamir Backup | Use Case |
|------|-----------|---------------|----------|
| **Managed** | Server (from service master key) | No | Traditional auth flows (OAuth, email, wallet signup) |
| **Self-Sovereign** | Client (from Neural Key) | Yes (3-of-5) | Maximum security with client-controlled keys |

**Managed identities** are created when users sign up via OAuth, email/password, or wallet authentication. The server derives the Identity Signing Key (ISK) from the service master key, allowing seamless onboarding without requiring users to manage cryptographic material.

**Self-sovereign identities** are created with a client-generated Neural Key that never leaves the device. These identities have full access to ceremonies like key rotation and recovery, and are protected by 3-of-5 Shamir secret sharing.

```
Identity Tier Lifecycle
┌─────────────────────┐
│  OAuth/Email/Wallet │
│      Signup         │
└─────────┬───────────┘
          │
          ▼
    ┌───────────┐          ┌────────────────┐
    │  Managed  │──────────│ Upgrade        │
    │  Identity │ ceremony │ Ceremony       │
    └───────────┘          └───────┬────────┘
                                   │
          ┌────────────────────────┘
          │
          ▼
    ┌─────────────────┐
    │ Self-Sovereign  │
    │    Identity     │
    └─────────────────┘
          ▲
          │
┌─────────┴───────────┐
│  Neural Key         │
│  Creation           │
└─────────────────────┘
```

Managed identities can be **upgraded** to self-sovereign through an upgrade ceremony, which generates a Neural Key and transfers control to the client.

## How the System Works

### The Neural Key

The Neural Key is a 32-byte (256-bit) high entropy cryptographic value that serves as the root secret for an identity. It has the following properties:

- Generated client-side using a cryptographically secure random number generator
- Never transmitted over the network or stored on the server
- The private key is never stored on a hard drive
- All other keys are derived from it deterministically
- Protected via Shamir Secret Sharing for disaster recovery
- Zeroized from memory immediately after use

When creating an identity, the client:

1. Generates a Neural Key locally
2. Derives an Identity Signing Key from the Neural Key
3. Derives a Machine Key for the current device
4. Sends only the public keys to the server
5. Splits the Neural Key into 5 Neural Shards for recovery

### Key Hierarchy

All keys in the system are derived from the Neural Key using HKDF-SHA256 with domain separation:

```
Neural Key (32 bytes, client-only)
    |
    +-- Identity Signing Key (Ed25519)
    |   Domain: "cypher:id:identity:v1" || identity_id
    |   Purpose: Signs machine enrollments, key rotations, recovery operations
    |
    +-- Machine Key [per device, per epoch]
        Domain: "cypher:shared:machine:v1" || identity_id || machine_id || epoch
        |
        +-- Signing Key (Ed25519)
        |   Domain: "cypher:shared:machine:sign:v1" || machine_id
        |   Purpose: Signs authentication challenges and messages
        |
        +-- Encryption Key (X25519)
            Domain: "cypher:shared:machine:encrypt:v1" || machine_id
            Purpose: Diffie-Hellman key exchange, encrypting data
```

**Notation:**

| Term | Description |
|------|-------------|
| `Domain` | The `info` parameter passed to HKDF, which determines the derived key's uniqueness |
| `\|\|` | Byte concatenation |
| `identity_id` | UUID assigned to the identity at creation time |
| `machine_id` | UUID assigned to each enrolled device |
| `epoch` | Integer that increments during key rotation ceremonies, producing new key material |

**Domain separation** ensures that even though all keys are derived from the same Neural Key, each derivation produces a completely different output because the HKDF `info` parameter includes a unique domain string (e.g., `"cypher:id:identity:v1"` vs `"cypher:shared:machine:v1"`). This prevents accidentally deriving the same key for different purposes, which would be a security vulnerability. The contextual identifiers (identity_id, machine_id, epoch) further ensure uniqueness within each key type.

### Machine Keys

Machine Keys are the primary credentials used for day-to-day authentication. Each device enrolled with an identity has its own Machine Key with the following characteristics:

- **Derived, not random**: Computed deterministically from the Neural Key, identity ID, machine ID, and epoch
- **Dual-purpose**: Contains both an Ed25519 signing key and an X25519 encryption key
- **Capability-based**: Each Machine Key has a set of capabilities controlling what operations it can perform
- **Revocable**: Can be revoked independently without affecting other devices
- **Epoched**: Key material rotates with epoch changes during key rotation ceremonies

Machine Key capabilities include:

| Capability | Description |
|------------|-------------|
| AUTHENTICATE | Can authenticate to zid |
| SIGN | Can sign challenges and messages |
| ENCRYPT | Can encrypt/decrypt data |
| SVK_UNWRAP | Can unwrap vault keys (for zero-vault integration) |
| MLS_MESSAGING | Can participate in MLS messaging groups |
| VAULT_OPERATIONS | Can access vault operations |

### Identity Lifecycle

1. **Creation**: Client generates Neural Key, derives keys, sends public keys to server
2. **Enrollment**: Additional devices are enrolled by deriving new Machine Keys
3. **Authentication**: Machine Keys prove identity via challenge-response
4. **Key Rotation**: Neural Key can be replaced, requiring a signature from the current Identity Signing Key and approval from 2+ enrolled devices
5. **Recovery**: If Neural Key is lost, reconstruct from 3 of 5 recovery shards
6. **Revocation**: Individual devices or entire identity can be revoked

### Namespaces

Namespaces provide multi-tenant isolation and organizational boundaries within zid. Every identity operates within at least one namespace, and all sessions and tokens are scoped to a specific namespace context.

#### Namespace Structure

```
Namespace
├── namespace_id: UUID
├── name: String
├── owner_identity_id: UUID
├── created_at: Timestamp
└── active: Boolean
```

When an identity is created, a default namespace is automatically created with the identity as its owner:

```
Identity Creation
    │
    ├── Creates Identity
    ├── Creates Namespace (owned by identity)
    └── Creates IdentityNamespaceMembership (role: Owner)
```

#### Namespace Roles

Identities can belong to multiple namespaces with different permission levels:

| Role | Value | Description |
|------|-------|-------------|
| Owner | 0x01 | Full control over namespace, can manage members and settings |
| Admin | 0x02 | Can manage members and perform administrative operations |
| Member | 0x03 | Basic access within the namespace |

#### Namespace Membership

The relationship between identities and namespaces is tracked via membership records:

```
IdentityNamespaceMembership
├── identity_id: UUID
├── namespace_id: UUID
├── role: NamespaceRole
└── joined_at: Timestamp
```

#### How Namespaces Affect Sessions

Every session is bound to a specific namespace. When a user authenticates, the resulting session and tokens include the namespace context:

```
Session
├── session_id
├── identity_id
├── machine_id
├── namespace_id  ← Scoped to namespace
└── ...

JWT Access Token Claims
├── sub: identity_id
├── machine_id
├── namespace_id  ← Included in token
├── session_id
└── ...
```

This enables:

- **Tenant isolation**: Users in different namespaces cannot access each other's resources
- **Context switching**: A single identity can operate in multiple namespaces with different roles
- **Audit trails**: All operations are traceable to a specific namespace context

#### Example: Multi-Organization Access

Consider a user who belongs to two organizations:

```
Alice's Identity
    │
    ├── Namespace: "Acme Corp" (role: Admin)
    │   └── Can manage team members, access admin features
    │
    └── Namespace: "Side Project" (role: Owner)
        └── Full control, billing, settings
```

When Alice logs in, she authenticates to a specific namespace. Her JWT tokens will contain that namespace's ID, and backend services can enforce namespace-scoped permissions accordingly.

### Policy Engine

The Policy Engine provides authorization and rate limiting for all operations. Every authentication attempt and sensitive operation is evaluated against configurable policies before being allowed to proceed.

#### Policy Context

Each policy evaluation receives a context containing:

```
PolicyContext
├── identity_id: UUID
├── machine_id: Option<UUID>
├── namespace_id: UUID
├── auth_method: AuthMethod
├── operation: Operation
├── resource: Option<Resource>
├── ip_address: String
├── user_agent: String
├── timestamp: u64
├── reputation_score: i32
└── recent_failed_attempts: u32
```

#### Policy Verdicts

The engine returns one of five verdicts:

| Verdict | Description |
|---------|-------------|
| Allow | Operation permitted |
| Deny | Operation blocked |
| RequireAdditionalAuth | Additional authentication factor required |
| RequireApproval | Multi-device approval needed |
| RateLimited | Too many attempts, try later |

#### Operation Risk Levels

Operations are classified by risk level, which determines security requirements:

**High-Risk Operations**:
- Disable Identity
- Freeze Identity
- Rotate Neural Key
- Change Password
- Revoke All Sessions

**Operations Requiring Multi-Device Approval**:
- Rotate Neural Key → 2 device approvals
- Unfreeze Identity → 2 device approvals

#### Rate Limiting

The policy engine enforces rate limits at multiple levels:

| Level | Window | Limit | Purpose |
|-------|--------|-------|---------|
| IP Address | 1 minute | 100 requests | Prevent brute force from single source |
| Identity | 1 hour | 1000 requests | Prevent account abuse |
| Failed Attempts | 15 minutes | 5 failures | Lock out after repeated failures |

Rate limit information is returned in response headers:

```
X-RateLimit-Limit: 100
X-RateLimit-Remaining: 95
X-RateLimit-Reset: 1705320060
```

#### Reputation System

Each identity maintains a reputation score (0-100) that influences policy decisions:

- **Starting score**: 50 (neutral)
- **Successful operations**: Increase score
- **Failed operations**: Decrease score
- **Score below threshold**: Automatic denial

The reputation system helps identify potentially compromised accounts or malicious actors without requiring manual intervention.

#### Policy Evaluation Flow

```
Request
    │
    ├── 1. IP Rate Limit Check (middleware)
    │
    ├── 2. Authentication
    │
    └── 3. Policy Evaluation
            │
            ├── Identity status (frozen?)
            ├── Machine status (revoked?)
            ├── Namespace status (active?)
            ├── Operation risk level
            ├── Reputation score
            ├── Failed attempt count
            └── Approval requirements
                    │
                    └── Verdict (Allow/Deny/RequireAuth/...)
```

### Challenge-Response Authentication

Machine Key authentication uses a challenge-response protocol:

1. Client requests a challenge from the server
2. Server generates a random 32-byte nonce with a 60-second expiry
3. Client signs the challenge using their Machine Key (Ed25519)
4. Server verifies the signature against the registered public key
5. On success, server issues JWT access token and refresh token

The challenge includes canonical encoding to prevent malleability attacks:

```
Challenge = EntityType || identity_id || machine_id || operation || nonce || expiry
```

### Session and Token Management

Upon successful authentication, the server issues:

- **Access Token (JWT)**: Short-lived (15 minutes), signed with Ed25519 (EdDSA), contains identity and machine claims
- **Refresh Token**: Long-lived (30 days), opaque string, enables obtaining new access tokens

Token security features:

- JWT signing keys are derived from a server-side master key using HKDF-SHA256 with epoch rotation
- The master key is designed to be stored in a Trusted Execution Environment (TEE); even if compromised, it cannot access or derive user keys since Neural Keys never leave client devices
- Refresh token rotation on each use (old tokens become invalid)
- Reuse detection: if a revoked refresh token is used, all tokens in that family are revoked
- Public keys published at `/.well-known/jwks.json` for external validation

### Recovery via Shamir Secret Sharing

The Neural Key is split into 5 Neural Shards using 3-of-5 Shamir Secret Sharing:

- Any 3 shards can reconstruct the original Neural Key
- Fewer than 3 shards reveal absolutely no information about the key
- Shards should be distributed to trusted custodians or stored in separate secure locations

**Credential storage model:** The client stores:
1. **Encrypted machine signing seed** - Enables passphrase-only login without Neural Key reconstruction
2. **Two encrypted Neural Shards** - For recovery operations that require Neural Key

Both are encrypted with XChaCha20-Poly1305 using a key derived from the user's passphrase via Argon2id (64MB memory, 3 iterations). The remaining 3 shards are given to the user to distribute to trusted custodians for disaster recovery.

Recovery process:

1. Collect 3 or more recovery shards
2. Reconstruct the Neural Key
3. Derive a new Identity Signing Key
4. Register new Machine Keys for current devices
5. Invalidate all previous sessions

## Authentication Methods

zid supports multiple authentication methods, each associated with an identity tier:

| Method | Description | Identity Tier | Use Case |
|--------|-------------|---------------|----------|
| Machine Key | Ed25519 challenge-response | Self-Sovereign | Primary authentication for enrolled devices |
| Email + Password | OPAQUE password-authenticated key exchange | Managed | Traditional account creation, account linking |
| OAuth | Google, X/Twitter, Epic Games | Managed | Social login, account linking |
| Wallet | EVM (SECP256k1), Solana (Ed25519) | Managed | Blockchain-based authentication |

**OPAQUE (Oblivious Pseudo-Random Function and Asymmetric Password-Authenticated Key Exchange)** ensures the server never sees plaintext passwords. Registration and login are each two-step protocols: the client blinds the password locally, the server evaluates the OPRF and returns a credential response, and the client finalizes—producing a shared session key without ever transmitting the password. The cipher suite uses Ristretto255, SHA-512, and Argon2id as the key stretching function.

The authentication system is designed to be extensible with OAuth and OIDC, allowing integration with any range of trusted identity providers. New providers can be added as modules to the system without modifying the core authentication logic.

Managed identities created through email, OAuth, or wallet authentication can be upgraded to self-sovereign status through an upgrade ceremony.

## Architecture

The system is composed of modular crates organized in three layers:

| Crate | Layer | Purpose |
|-------|-------|---------|
| `zid-crypto` | Core | Cryptographic primitives (Ed25519, X25519, ML-DSA-65, ML-KEM-768, OPAQUE, HKDF, DIDs) |
| `zid-storage` | Core | Storage interface with RocksDB (desktop, self-hosted) and encrypted Postgres (hosted) backends |
| `zid-policy` | Domain | Policy engine for authorization and rate limiting |
| `zid-identity-core` | Domain | Identity, Machine Key, and namespace management |
| `zid-sessions` | Domain | Session and JWT token management |
| `zid-integrations` | Domain | Event streaming (SSE) and webhooks |
| `zid-methods` | Application | Authentication methods (Machine Key, Email/OPAQUE, OAuth, Wallet) |
| `zid-server` | Application | HTTP API server (Axum) |
| `zid-client` | Application | Official CLI client |
| `zid-bin` | Application | Desktop GUI application (egui) |

## Getting Started

### Prerequisites

- Rust 1.75.0 or later
- OpenSSL development libraries
- For the `rocksdb` feature only (desktop app, single-node self-hosting): clang/libclang and a C++ toolchain

### Building

```bash
# Build all crates
cargo build --workspace

# Run tests
cargo test --workspace
```

RocksDB storage is off by default, so these commands do not build
`librocksdb-sys` (it needs clang/libclang and a C++ toolchain and takes about
15 minutes cold). Without it `zid-server` runs on Postgres (`DATABASE_URL`),
or on memory with `RUN_MODE=dev` and `STORAGE_BACKEND=memory`. Turn it on
with the `rocksdb` feature where local storage is needed:

```bash
# Self-hosted single-node server on RocksDB at DATABASE_PATH
cargo build --release -p zid-server --features rocksdb

# Desktop app (embeds zid-server on RocksDB; it is skipped without the feature)
cargo run -p zid-bin --features rocksdb

# Everything, RocksDB included (what CI's `rocksdb` job runs)
cargo test --workspace --all-features
```

A server built without the feature refuses to start when `STORAGE_BACKEND=rocksdb`
is set or `DATABASE_URL` is missing, and its error names the build command above.

### Running the Server

The server requires a service master key for JWT signing and encryption operations:

```bash
# Generate a random service master key (64 hex characters = 32 bytes)

# On Unix/Linux/macOS:
export SERVICE_MASTER_KEY=$(openssl rand -hex 32)

# On Windows PowerShell:
$env:SERVICE_MASTER_KEY = -join ((1..64) | ForEach-Object { '{0:x}' -f (Get-Random -Maximum 16) })

# Run the server on local RocksDB storage (or set DATABASE_URL for Postgres
# and drop --features rocksdb)
cargo run -p zid-server --features rocksdb
```

The server starts on `http://127.0.0.1:9999` by default.

### Configuration

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `SERVICE_MASTER_KEY` | Yes | - | 64-character hex string (32 bytes) for cryptographic operations |
| `BIND_ADDRESS` | No | `127.0.0.1:9999` | Server bind address |
| `DATABASE_URL` | No | - | Postgres URL (Neon pooled URL on Vercel). When set, records are stored in Postgres with application-level encryption; TLS `verify-full` is enforced for non-loopback hosts |
| `DATABASE_URL_UNPOOLED` | No | - | Direct Postgres URL used for migrations (required when `DATABASE_URL` is a Neon `-pooler` host) |
| `DATABASE_POOL_MAX_CONNECTIONS` | No | `5` | Connection pool size per instance |
| `DATABASE_MIGRATE_ON_START` | No | `true` | Apply migrations at startup (advisory-locked, safe with many instances) |
| `DATABASE_PATH` | No | `./data/zid.db` | RocksDB directory, used when `DATABASE_URL` is unset (builds with `--features rocksdb` only) |
| `DATABASE_ALLOW_PLAINTEXT_HOST` | No | - | Local proofs only: one single-label Postgres host (e.g. a container name) exempt from the forced `verify-full`, keeping the URL's `sslmode`. Refused when `VERCEL` is set; never set it for a hosted database |
| `PORT` | No | - | Port to listen on all interfaces when `BIND_ADDRESS` is unset (hosting platforms) |
| `RUN_MODE` | No | `prod` | Run mode (`dev` or `prod`) |
| `JWT_ISSUER` | No | `https://zid.zero.tech` | JWT issuer claim |
| `JWT_AUDIENCE` | No | `zero-vault` | JWT audience claim |
| `ACCESS_TOKEN_EXPIRY_SECONDS` | No | `900` (15 min) | Access token lifetime |
| `REFRESH_TOKEN_EXPIRY_SECONDS` | No | `2592000` (30 days) | Refresh token lifetime |
| `CORS_ALLOWED_ORIGINS` | No | `http://localhost:3000` | Allowed CORS origins (comma-separated) |
| `TRUSTED_PROXIES` | No | (empty) | Trusted proxy addresses for X-Forwarded-For |
| `OAUTH_CLIENTS` | No | `zpay-operator` | Apps that may sign users in through `/oauth/authorize` (authorization code + PKCE S256). Unset registers zpay's operator console (audience `z-billing`, redirect URI `https://zpay.zero.tech/operator/api/sign-in/callback`); `none` registers none; otherwise a JSON array. See [docs/integration/oauth-clients.md](docs/integration/oauth-clients.md) |
| `SERVICE_CLIENTS` | No | none | Services that sign in with their machine key for another service's audience (`POST /v1/auth/login/machine` with `audience`), e.g. aura-gateway for `z-billing`. JSON array of `{client_id, identity_id, audience[, disabled]}`; unset or `none` registers none. See [docs/integration/service-clients.md](docs/integration/service-clients.md) |

### Using the CLI Client

```bash
# Create an identity with client-side cryptography
# (You'll receive 3 Neural Shards to store securely for recovery)
cargo run -p zid-client -- create-identity --device-name "My Laptop"

# Authenticate with machine key (passphrase only required)
cargo run -p zid-client -- login

# View your credentials (identity, machine info)
cargo run -p zid-client -- show-credentials

# Add another device: on the NEW device, create its own key and a request
cargo run -p zid-client -- request-enrollment --identity-id <identity-id> --device-name "My Phone"
# ...then on a signed-in device, approve it (passphrase + 1 Neural Shard,
# or 3 shards on a device without stored shards); compare the fingerprints
cargo run -p zid-client -- enroll-machine --request enrollment-request.txt
# ...then log in on the new device with its passphrase
cargo run -p zid-client -- login

# List all enrolled machines
cargo run -p zid-client -- list-machines

# Refresh expired access token
cargo run -p zid-client -- refresh-token
```

#### Machine Management

```bash
# Remove a compromised or lost device
cargo run -p zid-client -- revoke-machine <machine-id> --reason "Device lost"

# Rotate a machine key (enroll a replacement as above, then revoke the old one)
cargo run -p zid-client -- revoke-machine <old-machine-id> --reason "Key rotation"
```

#### Neural Key Recovery

If you lose access to your device or need to recover your identity, use your Neural Shards:

```bash
# Recover identity using 3 Neural Shards and its identity ID (no login needed)
cargo run -p zid-client -- recover \
  --identity-id <identity-id> \
  --shard <shard1-hex> \
  --shard <shard2-hex> \
  --shard <shard3-hex> \
  --device-name "Recovery Device"
```

This rebuilds the identity key from the shards and signs a recovery request for a
fresh machine key made on this device. The identity keeps its ID, the recovery
device is enrolled, and every other machine of the identity is revoked.

**Shard storage recommendations:**
- Store your 3 user shards in separate secure locations
- Password manager (1 shard)
- Physical safe or safe deposit box (1 shard)
- Trusted family member or friend (1 shard)
- Never store all shards in the same location

See `crates/zid-client/README.md` for complete client documentation.

### Testing

Postgres-backed tests use `ZID_TEST_DATABASE_URL` when it is set (any Postgres
server; each test creates its own database). Otherwise they start, or reuse, a
local Docker container named `zid-test-postgres`; remove it with
`docker rm -f zid-test-postgres`. No hosted database account is needed.

```bash
# Run all unit tests
cargo test --workspace

# Run integration tests
cargo test --workspace --test '*' -- --ignored

# Run with output
cargo test --test identity_creation -- --ignored --nocapture
```

### Test Coverage

| Crate | Unit Tests | Description |
|-------|------------|-------------|
| `zid-crypto` | 116 | Cryptographic primitives, key derivation, Shamir sharing, PQ keys |
| `zid-methods` | 47 | Authentication methods, OAuth/OIDC, wallet signing |
| `zid-identity-core` | 37 | Identity and machine key management, namespaces, upgrades |
| `zid-policy` | 34 | Policy engine, rate limiting, authorization rules |
| `zid-sessions` | 21 | JWT tokens, session lifecycle, introspection |
| `zid-server` | 15 | API handlers, request context, validation |
| `zid-storage` | 53 | RocksDB, Postgres and memory backends, encryption, column families |
| `zid-integrations` | 8 | Webhooks, SSE events, external service integration |
| **Total** | **287** | |

**Doc Tests:** 7 passed, 1 ignored

**Integration Tests:** 3 end-to-end tests (requires running server)

```bash
# Generate coverage report (requires cargo-llvm-cov)
cargo llvm-cov --workspace --html
```

## API Reference

### Health

| Endpoint | Method | Description |
|----------|--------|-------------|
| `/health` | GET | Liveness probe |
| `/ready` | GET | Readiness probe (checks storage) |

### Authentication

| Endpoint | Method | Description |
|----------|--------|-------------|
| `/v1/auth/challenge` | GET | Get authentication challenge |
| `/v1/auth/login/machine` | POST | Machine key authentication |
| `/v1/auth/login/email/init` | POST | OPAQUE email login step 1 |
| `/v1/auth/login/email/finish` | POST | OPAQUE email login step 2 |
| `/v1/auth/login/wallet` | POST | Wallet signature authentication |
| `/v1/auth/oauth/:provider` | GET | Start OAuth login flow |
| `/v1/auth/oauth/:provider/callback` | POST | Complete OAuth login flow |
| `/v1/auth/refresh` | POST | Refresh access token |
| `/v1/auth/introspect` | POST | Token introspection |
| `/.well-known/jwks.json` | GET | Public keys for JWT validation |

### Identity Management

| Endpoint | Method | Description |
|----------|--------|-------------|
| `/v1/identity` | POST | Create identity (self-sovereign) |
| `/v1/identity` | GET | Get current identity |
| `/v1/identity/:identity_id` | GET | Get identity by ID |
| `/v1/identity/did/*did` | GET | Get identity by DID |
| `/v1/identity/email/register/init` | POST | Create email identity step 1 (OPAQUE) |
| `/v1/identity/email/register/finish` | POST | Email sign-up step 2 (OPAQUE): 202 with a `pending_sign_up_secret` for every address; the emailed link plus that secret creates the identity |
| `/v1/identity/oauth/:provider` | POST | Initiate OAuth identity creation |
| `/v1/identity/oauth/:provider/callback` | POST | Complete OAuth identity creation |
| `/v1/identity/wallet/challenge` | POST | Initiate wallet identity creation |
| `/v1/identity/wallet/verify` | POST | Complete wallet identity creation |
| `/v1/identity/tier` | GET | Get identity tier status |
| `/v1/identity/upgrade` | POST | Upgrade managed to self-sovereign |
| `/v1/identity/freeze` | POST | Freeze identity |
| `/v1/identity/unfreeze` | POST | Unfreeze identity |
| `/v1/identity/recovery` | POST | Recovery onto a new machine (no session; signed by the identity key) |
| `/v1/identity/rotation` | POST | Key rotation ceremony |

### Machine Management

| Endpoint | Method | Description |
|----------|--------|-------------|
| `/v1/machines/enroll` | POST | Enroll machine |
| `/v1/machines` | GET | List machines |
| `/v1/machines/:machine_id` | DELETE | Revoke machine (needs a recent sign-in) |

### Credentials

| Endpoint | Method | Description |
|----------|--------|-------------|
| `/v1/credentials` | GET | List all credentials |
| `/v1/credentials/email/register/init` | POST | Attach email credential step 1 (OPAQUE) |
| `/v1/credentials/email/register/finish` | POST | Attach email credential step 2 (OPAQUE) |
| `/v1/credentials/wallet` | POST | Attach wallet credential |
| `/v1/credentials/oauth/:provider` | POST | Start OAuth link flow |
| `/v1/credentials/oauth/:provider/callback` | POST | Complete OAuth link flow |
| `/v1/credentials/:method_type/:method_id` | DELETE | Revoke credential (needs a recent sign-in) |
| `/v1/credentials/:method_type/:method_id/primary` | PUT | Set primary credential (needs a recent sign-in) |

### Sessions

| Endpoint | Method | Description |
|----------|--------|-------------|
| `/v1/session/revoke` | POST | Revoke session |
| `/v1/session/revoke-all` | POST | Revoke all sessions |

### Namespace Management

| Endpoint | Method | Description |
|----------|--------|-------------|
| `/v1/namespaces` | GET | List namespaces |
| `/v1/namespaces` | POST | Create namespace |
| `/v1/namespaces/:namespace_id` | GET | Get namespace |
| `/v1/namespaces/:namespace_id` | PATCH | Update namespace |
| `/v1/namespaces/:namespace_id` | DELETE | Delete namespace |
| `/v1/namespaces/:namespace_id/deactivate` | POST | Deactivate namespace |
| `/v1/namespaces/:namespace_id/reactivate` | POST | Reactivate namespace |
| `/v1/namespaces/:namespace_id/members` | GET | List members |
| `/v1/namespaces/:namespace_id/members` | POST | Add member |
| `/v1/namespaces/:namespace_id/members/:identity_id` | PATCH | Update member |
| `/v1/namespaces/:namespace_id/members/:identity_id` | DELETE | Remove member |

### Integrations

| Endpoint | Method | Description |
|----------|--------|-------------|
| `/v1/events/stream` | GET | SSE event stream (mTLS) |
| `/v1/integrations/register` | POST | Register service (Admin) |

## Cryptographic Standards

### Classical Cryptography

| Operation | Algorithm | Standard |
|-----------|-----------|----------|
| Signatures | Ed25519 | RFC 8032 |
| Key Exchange | X25519 | RFC 7748 |
| Encryption | XChaCha20-Poly1305 | RFC 8439 |
| Key Derivation | HKDF-SHA256 | RFC 5869 |
| Password Authentication | OPAQUE (Ristretto255, SHA-512, Argon2id) | RFC 9497 |
| Password KSF | Argon2id (64MB, 3 iterations) | RFC 9106 |
| Non-password Hashing | BLAKE3 | - |

### Post-Quantum Cryptography

All machine keys use PQ-Hybrid cryptography, combining classical keys (Ed25519 + X25519) with post-quantum keys (ML-DSA-65 + ML-KEM-768) for defense against both classical and quantum computing threats.

| Operation | Algorithm | Standard | Key/Signature Size |
|-----------|-----------|----------|-------------------|
| PQ Signatures | ML-DSA-65 | FIPS 204 | 1,952 B / 3,309 B |
| PQ Key Encapsulation | ML-KEM-768 | FIPS 203 | 1,184 B / 1,088 B |

```rust
use zid_crypto::{derive_machine_keypair, MachineKeyCapabilities};

// Derive PQ-Hybrid machine keys
let keypair = derive_machine_keypair(
    &neural_key,
    &identity_id,
    &machine_id,
    epoch,
    MachineKeyCapabilities::FULL_DEVICE,
)?;

// Classical keys (present for OpenMLS compatibility)
let ed25519_pk = keypair.signing_public_key();       // 32 bytes
let x25519_pk = keypair.encryption_public_key();     // 32 bytes

// Post-quantum keys (always present)
let pq_sign_pk = keypair.pq_signing_public_key();       // 1,952 bytes (ML-DSA-65)
let pq_enc_pk = keypair.pq_encryption_public_key();     // 1,184 bytes (ML-KEM-768)
```

See [Quantum Considerations](docs/encryption/quantum.md) for migration strategy and threat analysis.

## Decentralized Identifiers (DIDs)

zid supports the W3C `did:key` method for representing Ed25519 public keys as Decentralized Identifiers. This provides interoperability with the broader decentralized identity ecosystem.

### DID Format

Identity and Machine public keys can be represented as `did:key` identifiers:

```
did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK
       │    └── Base58btc-encoded (multicodec prefix + public key)
       └── Multibase prefix (z = base58btc)
```

The encoding follows the [did:key specification](https://w3c-ccg.github.io/did-method-key/):

1. Prepend multicodec prefix `0xed01` (Ed25519 public key)
2. Encode with base58btc
3. Prepend multibase prefix `z`
4. Prepend `did:key:`

### Usage

```rust
use zid_crypto::{ed25519_to_did_key, did_key_to_ed25519, is_valid_ed25519_did_key};

// Convert public key to DID
let public_key: [u8; 32] = /* ... */;
let did = ed25519_to_did_key(&public_key);
// => "did:key:z6Mk..."

// Parse DID back to public key
let recovered_key = did_key_to_ed25519(&did)?;
assert_eq!(public_key, recovered_key);

// Validate a DID string
if is_valid_ed25519_did_key(&did) {
    // Valid Ed25519 did:key
}
```

### Use Cases

- **Interoperability**: Share identity public keys with external systems using standard DID format
- **Verifiable Credentials**: Issue and verify credentials using `did:key` as the issuer/subject
- **Cross-system Identity**: Reference zid identities in systems that support DIDs
- **Key Discovery**: Derive the public key directly from the DID without network lookups

## Security Properties

- **Client-Controlled Keys**: Neural Key never leaves client devices
- **Deterministic Derivation**: All keys derived reproducibly from Neural Key
- **Zeroization**: Sensitive material erased from memory after use
- **No Unsafe Code**: Entire codebase uses `#![forbid(unsafe_code)]`
- **Domain Separation**: Unique domain strings prevent key reuse across purposes
- **Canonical Encoding**: Signed messages use deterministic binary format
- **OPAQUE PAKE**: Server never sees plaintext passwords; resistant to pre-computation and offline dictionary attacks
- **Rate Limiting**: Built-in rate limiting per identity and operation
- **Token Security**: EdDSA-signed JWTs with short expiry and refresh rotation
- **Comprehensive Revocation**: Per-session, per-identity, and epoch-level revocation

## Security Auditing

**This software is in alpha and has not undergone professional security audits.** We do not guarantee the security of this system. While we have designed zid with security as a primary concern and follow cryptographic best practices, unaudited software may contain vulnerabilities.

Users and developers should:

- Evaluate the system carefully before using it in production environments
- Consider the alpha status when making decisions about sensitive deployments
- Wait for further hardening and audit completion if your threat model requires verified security

Our intention is to pursue multiple independent security audits as zid matures. This section will be updated with audit reports, findings, and remediations as they become available.

## Integrating with Your Application

### Getting Started

You can integrate zid into your application by either using the hosted service at **https://auth.zero.tech** or running your own server.

**Option 1: Use the hosted service**

Point your application to the Cypher-managed server:

```rust
const AUTH_SERVER: &str = "https://auth.zero.tech";
```

**Option 2: Self-host**

Run your own zid server (see [Running the Server](#running-the-server)) and point to your instance.

### Required Dependencies

Add these to your `Cargo.toml` for Rust applications:

```toml
[dependencies]
reqwest = { version = "0.12", features = ["json"] }
serde = { version = "1.0", features = ["derive"] }
serde_json = "1.0"
jsonwebtoken = "9.0"     # For local JWT validation
tokio = { version = "1.0", features = ["rt-multi-thread", "macros"] }
```

For client-side cryptographic operations (identity creation, machine enrollment):

```toml
[dependencies]
zid-crypto = { git = "https://github.com/cypher-agi/zero-id" }
```

### SDK Roadmap

We intend to provide:

- **Formal OpenAPI Specification** - Machine-readable API definition for code generation
- **TypeScript SDK** - First-class support for Node.js and browser applications
- **Additional language SDKs** - Based on community demand

Until SDKs are available, integrate via the REST API as shown below.

### Token Introspection

The simplest integration method - validate tokens by calling the introspection endpoint:

```rust
let response = client
    .post("http://127.0.0.1:9999/v1/auth/introspect")
    .json(&json!({ "token": token, "operation_type": "protected" }))
    .send()
    .await?;

let info: IntrospectResponse = response.json().await?;
if info.active {
    // Token is valid, info.identity_id contains the user
}
```

### JWKS Validation

For better performance, validate JWTs locally using the public keys from `/.well-known/jwks.json`:

1. Fetch JWKS once at startup (and periodically refresh)
2. Decode JWT and extract `kid` (key ID) from header
3. Find matching key in JWKS
4. Verify signature and claims locally

This eliminates a network round-trip for each request.

## Project Status

**Current Version**: 0.1.1 (Alpha)

The system is feature-complete with all major subsystems implemented:

- Identity creation and lifecycle management
- Multi-device enrollment and revocation
- Multiple authentication methods
- JWT token issuance and validation
- Session management with refresh rotation
- Rate limiting and policy enforcement
- Event streaming and webhooks

## Contributing

```bash
# Format code
cargo fmt --all

# Check lints
cargo clippy --workspace --all-targets -- -D warnings

# Run tests
cargo test --workspace

# Same with RocksDB and the desktop app (slow first build, needs clang)
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

## License

MIT License
