# One service on Vercel, storage as an adapter

Status: implemented, P1-P8 (choices made while building are under Build
notes at the end). Owner: COO11's channel (#zauth); built by ENG156.

The user gave three directions:

1. Vercel runs everything. All functionality of every crate is reachable in one
   program, `zid-server`. Nothing stays a separate binary unless it is pure dev
   tooling.
2. Storage is an adapter that works the same way on every implemented database
   (Postgres and RocksDB at least). Config selects it, and one shared test suite
   runs on each.
3. Self-custody may run as a separate component only if security requires it.

This document says what is missing today, how each piece gets wired in, what
cannot run on Vercel as-is, and how the build is split. Every open choice
records the recommended option under **Decisions**, and any of them can be
changed later.

Out of scope: the credential fixes (listing all credentials, set-primary and
email credential removal). They are tracked as a separate todo.

## 1. Where things stand

Production runs `zid-server` from `Dockerfile.vercel`
(`cargo build --release --locked -p zid-server --no-default-features`, so no
RocksDB). It uses Neon Postgres, with one hourly cron (`/cron/cleanup`) in
`vercel.json`.

### Binaries

| Binary | What it is | Decision |
|---|---|---|
| `zid-server` | The identity service | **The one service.** Everything below is wired into it. |
| `zid-bin` | egui desktop app. It embeds `zid-server` on RocksDB for offline use. | Stays separate. It is a client on the user's device that holds the user's keys (see section 5). It embeds the same `zid-server` library and router, so the server has no second code path. |
| `zid-client` | CLI client | Stays separate. It is a client and dev/ops tool, not a service. |
| `zid-prove` | End-to-end proof client (ENG141) | Stays separate: dev tooling, and the e2e check for this plan. |
| `tests` | Integration tests | CI only. |

### Functionality that production never reaches

| Item | Why it is dead | Where it gets wired (section 2) |
|---|---|---|
| `publish_event`, SSE and webhooks | `IdentityNoOpPublisher` and `NoOpEventPublisher` are wired in `state.rs` | 2.1, 2.2, 2.3 |
| Integrations endpoints | `INTEGRATIONS_ENABLED=false` on Vercel because `X-Client-Cert*` headers can be forged | 2.4 |
| Webhook retries | `tokio::spawn` loop in `zid-integrations/src/service/webhooks.rs`. Nothing keeps it alive on Vercel. | 2.2 |
| SSE stream | It holds a connection open and fans out through an in-memory `mpsc`, which only reaches subscribers on the same instance | 2.3 |
| `revoke_service`, `update_webhook_config` | No route | 2.5 |
| `cleanup_old_webhooks` | No job | 2.6 |
| `rotate_signing_key` | No route or job | 2.6, 2.7 |
| `revoke_token_family` | No route | 2.5 |
| `disable_identity`, `enable_identity` | No route | 2.5 |
| `check_identity_rate_limit` | Never called | 2.8 |
| `state::migrate_database` | No CLI flag or route | 2.9 |
| Expired sessions and refresh tokens | `/cron/cleanup` only removes nonces, challenges, OAuth states and OPAQUE login states | 2.6 |
| OAuth providers | Off until their env vars are set | 2.10 |

## 2. Wiring each piece into the one service

### 2.1 Event publishers

A new `zid-server/src/events.rs` adds two adapters: `IdentityEventBridge`
implements `zid_identity_core::EventPublisher`, and `SessionEventBridge`
implements `zid_sessions::EventPublisher`. Each converts its crate's
`RevocationEvent` into `zid_integrations::RevocationEvent` and calls
`IntegrationsService::publish_event`. `state.rs` swaps the two no-op
publishers for them. The crate dependency graph stays as it is, because only
`zid-server` knows all three event types.

`publish_event` keeps doing what it does now: it assigns a per-namespace
sequence and stores the event in `revocation_events`. It changes in two ways:

- The in-memory SSE broadcast is dropped (see 2.3).
- `queue_webhook_delivery` writes outbox rows instead of spawning tasks
  (see 2.2).

Decision: the event is published after the state change commits, in the same
request. If publishing fails, the error is logged with `identity_id`,
`event_type` and `namespace_id`, and the request still succeeds, because the
revocation itself has taken effect. Writing the event in the same batch as the
state change (a strict transactional outbox) is a follow-up. It needs the
identity-core and sessions batches to accept extra ops, and those crates are
taking security fixes right now.

### 2.2 Webhooks: outbox drained by cron

- For every subscribed service, `publish_event` writes one outbox row into
  `webhook_delivery_log`, keyed by `(due_at BE, service_id, event_id)`, with
  status `pending`, `attempt = 0` and `first_attempt_at`.
- `IntegrationsService::drain_webhooks(budget: Duration, max: usize)` pages
  through due rows. It delivers each one with the existing `deliver_webhook`
  (which is HMAC-signed and has a timeout), then does one of three things:
  - marks the row as success,
  - marks it as a client error (4xx, not retried),
  - re-keys it to `now + calculate_retry_delay(attempt)`.

  `should_abandon_webhook` still applies. Each row is claimed by
  compare-and-swap (section 3.2), so two concurrent drains never deliver the
  same row twice.
- The new route `GET /cron/webhooks` (with `CRON_SECRET`) runs one drain. In
  `vercel.json` it is scheduled `* * * * *`.
- Self-hosted and desktop servers without `CRON_SECRET` call the same
  `drain_webhooks` from the existing in-process interval loop
  (`spawn_cleanup_task`). The delivery code is the same everywhere, and the
  `tokio::spawn` retry loop is deleted.

Decision: delivery happens only from cron, never inline in the request that
caused the event. A slow webhook receiver must not add latency to a
revocation, and Vercel does not guarantee work after the response is sent.
Delivery latency is at most about 1 minute plus the retry backoff.

### 2.3 Event consumption: polling, plus a bounded SSE stream

- New route `GET /v1/integrations/events?after=<seq>&namespace=<id>&limit=<n>`
  (integration auth, see 2.4). It returns stored events after a sequence,
  filtered by `should_deliver_event`. This is the primary consumption path and
  works the same on every host.
- `GET /v1/events/stream` stays, rebuilt on storage. It backfills from
  `Last-Event-ID` (the sequence), then polls storage every 2 s. It closes after
  `SSE_MAX_SECONDS` (default 240, below the Vercel function duration limit)
  with a final `retry:` hint, and clients reconnect with `Last-Event-ID`.
- The in-memory `register_sse_stream` and `broadcast_to_sse_streams` registry
  is removed. On several instances it only reached subscribers on the
  publishing instance.

Decision: polling is the contract, and SSE is a convenience built on the same
query. Neither depends on instance affinity.

### 2.4 Integration authentication without mTLS headers

- Integration services authenticate with **API keys**. The admin route
  `POST /v1/admin/integrations` (see 2.5) returns
  `zid_sk_<base64url(32 random bytes)>` once. The server stores only
  `HMAC-SHA256(lookup key, secret)` in a new hashed-key column family,
  `integration_api_keys`, which maps to `service_id`. Clients send
  `Authorization: Bearer zid_sk_...`. Lookup compares hashes in constant time
  and rejects revoked services.
- `POST /v1/admin/integrations/:id/keys` rotates the key. The old key stays
  valid until a `grace_seconds` deadline, at most 24 h.
- `extract_and_validate_client_cert` and the `X-Client-Cert*` headers are
  removed, along with `integration_services_by_cert` (it is migrated away).
  `POST /v1/integrations/register` (self-registration by certificate) is
  removed: registration is an admin action.
- Once this lands, `INTEGRATIONS_ENABLED` defaults to `true` everywhere and
  `Dockerfile.vercel` stops pinning it to `false`. The flag stays as an
  opt-out.

Decision: API keys rather than signed client JWTs (RFC 7523). They are
symmetric and therefore post-quantum safe. Callers need no key-pair
management, and the server-side check is one hashed lookup. Signed client JWTs
can be added later as a second credential type on the same service record.

### 2.5 Admin routes behind proper authorization

- New `AdminUser` extractor in `zid-server/src/extractors.rs`. It requires a
  valid access token whose `identity_id` is listed in `ADMIN_IDENTITY_IDS`
  (comma-separated UUIDs, read at startup). The identity must be
  self-sovereign, so a managed identity cannot gain admin. The session must
  have authenticated within `ADMIN_MAX_AUTH_AGE_SECS` (default 300). Anything
  else returns 403, and every admin call is logged at `info` with the admin's
  `identity_id`, the action and the target.
- New routes in `zid-server/src/api/admin.rs`:

| Route | Calls |
|---|---|
| `POST /v1/admin/identities/:id/disable` | `IdentityCore::disable_identity` |
| `POST /v1/admin/identities/:id/enable` | `IdentityCore::enable_identity` |
| `POST /v1/admin/token-families/:id/revoke` | `SessionService::revoke_token_family` |
| `POST /v1/admin/signing-keys/rotate` | `SessionService::rotate_signing_key` (forced; cron does the scheduled one) |
| `POST /v1/admin/integrations` | register service, returns API key |
| `POST /v1/admin/integrations/:id/keys` | rotate API key |
| `POST /v1/admin/integrations/:id/revoke` | `Integrations::revoke_service` |
| `PUT /v1/admin/integrations/:id/webhook` | `Integrations::update_webhook_config` |

Decision: admins are an env allowlist of identities, checked on a normal
session token. There is no static admin bearer secret (`CRON_SECRET` stays
for cron only) and no new role store. With no `ADMIN_IDENTITY_IDS` set, every
admin route returns 403.

### 2.6 Cleanup on cron

`/cron/cleanup` is extended. It works in pages with a time budget (default
50 s) and reports counts per family:

- **Sessions.** New `SessionService::cleanup_expired(now, budget)` removes
  expired sessions with their `sessions_by_identity` and
  `sessions_by_token_hash` index rows.
- **Refresh tokens.** The same call removes expired or revoked refresh tokens
  with their `refresh_tokens_by_family` rows. Revoked rows are kept for
  `REVOKED_TOKEN_RETENTION_SECS` (default 7 days) so reuse detection still
  works.
- **Webhooks.** `cleanup_old_webhooks` is wired in.
- **Events.** `revocation_events` and `processed_event_ids` older than
  `EVENT_RETENTION_DAYS` (default 30) are deleted.
- **Signing keys.** Keys past `expires_at` are deleted.

Work left over when the budget runs out is picked up by the next run, so the
job stays safe under the Vercel function duration limit. The schedule stays
daily.

### 2.7 Signing-key rotation on several instances

Today every instance caches the signing keys in memory (`signing_keys`,
`current_key_id`), so a rotation on one instance is invisible to the others.

- New route `GET /cron/rotate-signing-key`, scheduled daily. It rotates only
  when the current key is older than `SIGNING_KEY_ROTATION_DAYS` (default 30),
  so a daily trigger is idempotent. Rotation claims the new epoch with
  `put_if_absent`, so two concurrent runs create one key.
- `SessionService` reloads signing keys from storage when it sees an unknown
  `kid` and at most every 60 s otherwise. The previous key stays valid for
  verification for `access_token_ttl + 2 × reload interval`, instead of the
  fixed 3600 s.

### 2.8 Per-identity rate limits

- `AuthenticatedUser` calls `check_identity_rate_limit(identity_id)` after
  validating the token and returns 429 with the `X-RateLimit-*` headers. Login
  routes call it once the identity is known.
- Rate-limit state moves from "in-memory map, persisted best-effort" to a
  compare-and-swap update in storage per key. That makes one global limit on
  every instance, instead of one limit per instance. The startup scan
  (`PolicyEngine::initialize` loads every row) is replaced by a lazy per-key
  read, so Vercel cold starts no longer get slower as the table grows.

### 2.9 Migrations

`zid-server --migrate` runs `state::migrate_database` and exits. It is meant
for a deploy step or an operator. Startup migrations (advisory-locked,
`DATABASE_MIGRATE_ON_START=true`) stay the Vercel default. A migration only
runs once even when instances start together.

### 2.10 OAuth providers

No code change. Google, X and Epic switch on when their
`OAUTH_<PROVIDER>_CLIENT_ID`, `_CLIENT_SECRET` and `_REDIRECT_URI` are set in
the Vercel project. That step is for the user (secrets). zid-prove keeps
skipping those flows when the providers are off.

## 3. Storage adapter

### 3.1 How close it is today

There are two layers already:

- `KvBackend`: an object-safe byte store (`get`, `put`, `put_if_absent`,
  `delete`, `exists`, `scan_prefix`, `write_batch`). It has two
  implementations: `MemoryBackend` and `PostgresBackend`.
- `EncryptedStorage`: implements the typed `Storage` trait over any
  `Arc<dyn KvBackend>`. It seals values (XChaCha20-Poly1305), HMACs user
  identifiers in keys, validates column families and builds atomic batches.

The gap is RocksDB. `RocksDbStorage` implements `Storage` directly and skips
`EncryptedStorage`. So on RocksDB:

- values are plain bincode,
- hashed-key families are not hashed,
- error and column-family behavior comes from separate code.

`AnyStorage` is an enum that switches between the two.

The conformance checks (`encrypted_tests.rs`) exist but are `pub(crate)` and
only partly shared. Postgres runs seven of them, RocksDB five, and
`any.rs` runs four on both.

The backend is selected by inference: `DATABASE_URL` set means Postgres,
otherwise RocksDB.

### 3.2 Target

```mermaid
flowchart LR
  services[identity-core / sessions / methods / policy / integrations] --> S[Storage trait]
  S --> E[EncryptedStorage]
  E --> K{{Arc dyn KvBackend}}
  K --> M[MemoryBackend]
  K --> R[RocksDbBackend]
  K --> P[PostgresBackend]
```

- **One behavior.** A new `RocksDbBackend` implements `KvBackend` (one RocksDB
  column family per zid column family, raw bytes, `WriteBatch` for
  `write_batch`, and a mutex for `put_if_absent` and CAS). Every backend sits
  under `EncryptedStorage`, so encryption, key hashing, AAD binding and error
  mapping are the same code on every database. `AnyStorage` becomes a type
  alias for `EncryptedStorage`, so callers do not change.
- **Two new `KvBackend` operations**, with an implementation on every backend:
  - `scan_prefix_page(cf, prefix, start_after: Option<&[u8]>, limit)` for
    paged cleanup and event polling. Without it `scan_all` loads and decrypts
    a whole family per request.
  - `compare_and_swap(cf, key, expected: Option<&[u8]>, new: Option<&[u8]>) -> bool`.
    It compares the exact stored bytes, which is safe because envelopes carry
    random nonces. It is needed for outbox claims, rate-limit counters and
    key rotation. On Postgres it is one conditional `UPDATE`, `INSERT` or
    `DELETE`. On RocksDB and memory it runs under the backend mutex.
- **Selection by config.** `STORAGE_BACKEND=postgres|rocksdb|memory`:
  - `postgres` reads the `DATABASE_*` variables.
  - `rocksdb` reads `DATABASE_PATH`.
  - `memory` is allowed only with `RUN_MODE=dev`.

  When `STORAGE_BACKEND` is unset, today's inference still applies, so
  existing deployments keep working. Selecting a backend that was not compiled
  in, or `rocksdb` when `VERCEL` is set, fails at startup with a clear message.
- **Shared test suite.** A public module `zid_storage::conformance` (feature
  `testing`) covers both layers:
  - byte-level checks on `KvBackend`: bounds, `0xFF` prefixes, batch
    atomicity, concurrent `put_if_absent` and CAS each with one winner, and
    paging,
  - typed checks on `Storage`, all of the current ones included.

  A macro, `kv_backend_conformance!(name, async_ctor)`, expands to one
  `#[tokio::test]` per check. It is invoked for memory, RocksDB (tempdir) and
  Postgres (`testing::fresh_database_url`). A new check added to the suite
  therefore runs on every backend. Backend-specific tests (concurrent
  migrations, reopen) stay next to their backend.
- **Features.** The `rocksdb` cargo feature stays, off by default: the
  workspace build, the test suite and Vercel build without it (no clang or
  C++, and no 15-minute librocksdb-sys build). The desktop app and
  self-hosted single-node servers opt in with `--features rocksdb`, and CI's
  `rocksdb` job runs clippy and the tests with all features. Postgres is always compiled in (sqlx on rustls). A
  future backend such as SQLite only implements `KvBackend` and joins the
  macro.

### 3.3 Existing RocksDB data

Desktop and self-hosted RocksDB directories hold plaintext bincode. On open,
`RocksDbBackend` reads a format marker (new `zid_meta` family). With no
marker and a non-empty database, it migrates once:

1. Read every record with the legacy `RocksDbStorage` reader (kept,
   read-only, behind the `rocksdb` feature).
2. Write them through `EncryptedStorage` into `<path>.v2`.
3. Write the marker, swap the directories, and keep `<path>.v1-backup` until
   the next successful start.

If the migration fails, nothing changes and the error names the path.

Decision: encrypt RocksDB as well, using the same master key that the desktop
already persists in `server_master.key`. "Same behavior on every database"
then covers at-rest protection too, and one conformance suite can assert it.

## 4. What cannot run on Vercel as-is

| Constraint | Effect | Recommended answer |
|---|---|---|
| No persistent disk; many short-lived instances | RocksDB cannot be the store | Postgres (Neon) only on Vercel. RocksDB is for the desktop app and single-node self-hosting. Startup refuses `rocksdb` when `VERCEL` is set. |
| No background work after the response | `tokio::spawn` webhook retries and the in-process cleanup loop never run | Outbox and cron (2.2, 2.6). The in-process loop remains only for hosts without `CRON_SECRET`. |
| Function duration limit | Long SSE connections and unbounded cron jobs are cut off | Bounded SSE with `Last-Event-ID` resume, a polling endpoint, and paged cron work with a time budget (2.3, 2.6) |
| No instance affinity | In-memory SSE fan-out, rate limits and signing-key caches diverge between instances | Storage-backed events, CAS rate limits and key reload (2.3, 2.7, 2.8) |
| No mTLS at the edge | Client-cert headers can be forged | API keys (2.4) |
| Cold starts | Startup scans (rate limits) and migrations slow the first request | Lazy rate-limit reads (2.8). Migrations are advisory-locked and do nothing once applied. |
| Cron frequency per plan | Per-minute webhook drain needs Vercel Pro (Hobby allows daily) | **User action:** confirm the plan. On Hobby, webhook delivery degrades to once a day and polling (2.3) is the reliable path. |

## 5. Self-custody decision

What "custody" means here today:

- **Self-sovereign identities.** The Neural Key, its Shamir shards and the
  identity signing key are generated and kept on the client (`zid-bin`,
  `zid-client`). The server only ever stores public keys and receives
  signatures. zid-prove's `self_custody` suite proves this flow.
- **Managed identities.** The identity signing key is derived from
  `SERVICE_MASTER_KEY` inside `zid-server`, along with the JWT signing seeds
  and the storage keys. The derived private key is never stored or used after
  creation (`_keypair` in `managed.rs`).
- **Escrowed backup vault.** This exists only on the unmerged
  `feature/pq-auth-and-custody` branch (`services/vaultd`). It is a vault
  with its own database, its own KEK and its own signing material, and it
  releases encrypted backups to an approved recovery key.

Decision:

1. **No separate custody component now.** Self-sovereign custody already
   lives on the user's device by construction. Moving any of it into a server
   component would weaken it, and leaving it out of `zid-server` is not a
   "separate service". Managed-tier key derivation stays in `zid-server`.
   Another process on Vercel would need the same `SERVICE_MASTER_KEY` in its
   env, so it would hold the same secret with the same exposure and add no
   isolation.
2. **If the escrow vault is brought over, it is a separate component.**
   Security requires that. The vault's KEK decrypts every escrowed backup. In
   the same process as the internet-facing auth service, one RCE or env leak
   in the larger service exposes the auth signing keys and every backup
   together. The vault then runs as a second service in the same
   `vercel.json` `services` block (still "Vercel runs everything"), with:
   - its own Neon database and role,
   - its own `VAULT_KEK`, never present in `zid-server`'s env,
   - no shared code path beyond the protocol crate,
   - auth-to-vault trust through a signed grant only, as in the branch
     design.
3. Follow-up, not in this build: hide `SERVICE_MASTER_KEY` behind a
   `KeyCustody` trait so it can later move to a KMS without touching callers.

## 6. Build pieces

Every piece:

- starts with `git_start_task` from the latest main,
- ships through the merge queue,
- passes `cargo fmt --all -- --check`,
  `cargo clippy --workspace --all-targets -- -D warnings` (CI's `rocksdb` job
  adds `--all-features`) and its own check
  below.

The end-to-end check is ENG141's proof:

- `./scripts/prove-local.sh` runs on Postgres and the Vercel build flags.
- After P4, `ZID_STORAGE=rocksdb ./scripts/prove-local.sh` runs the same
  proof on RocksDB.

Sequencing around the security fixes now landing in `zid-storage`,
`zid-sessions`, `zid-methods`, `zid-identity-core` and `zid-server`: a piece
starts only once the queue has no open entry touching its paths. P1 and P4
are small and go first. Pieces that share `zid-server/src/lib.rs` (the route
table), `vercel.json` or `extractors.rs` are chained, not parallel.

| Id | Piece | Paths | After | Check |
|---|---|---|---|---|
| P1 | Public conformance suite and macro; run it on memory, current RocksDB and Postgres | `crates/zid-storage/src/conformance/**`, `src/encrypted_tests.rs` (removed), `src/testing.rs`, `src/lib.rs`, `src/any.rs`, `src/rocksdb_impl.rs`, `src/backend/postgres/tests.rs`, `src/backend/memory.rs` | storage security fixes | `cargo test -p zid-storage --all-features` (Postgres via `ZID_TEST_DATABASE_URL` or local Docker) |
| P2 | `KvBackend::scan_prefix_page` and `compare_and_swap` on memory and Postgres, plus conformance checks | `crates/zid-storage/src/backend/**`, `src/encrypted.rs`, `src/traits.rs`, `src/conformance/**` | P1 | `cargo test -p zid-storage --all-features` |
| P3 | `RocksDbBackend` under `EncryptedStorage`, legacy plaintext migration, `AnyStorage` alias | `crates/zid-storage/src/backend/rocksdb.rs` (new), `src/rocksdb_impl.rs`, `src/any.rs`, `src/lib.rs`, `src/column_families.rs`, `crates/zid-server/src/state.rs`, `crates/zid-server/src/embedded.rs` | P2, P4 | `cargo test -p zid-storage --all-features`; `cargo test -p zid-server`; `cargo test -p zid-bin`; `ZID_STORAGE=rocksdb ./scripts/prove-local.sh`; `./scripts/prove-local.sh` |
| P4 | `STORAGE_BACKEND` selection, Vercel guard against RocksDB, `--migrate` flag, `ZID_STORAGE=rocksdb` mode in prove-local | `crates/zid-server/src/database_config.rs`, `src/config.rs`, `src/main.rs`, `scripts/prove-local.sh` | server security fixes | `cargo test -p zid-server database_config`; `cargo build -p zid-server --no-default-features`; both prove-local runs |
| P5 | Cron maintenance: session and refresh-token cleanup, webhook and event retention, paged with a budget; scheduled key rotation and key reload | `crates/zid-sessions/src/service/{cleanup.rs,keys.rs,mod.rs}`, `crates/zid-methods/src/service/cleanup.rs`, `crates/zid-integrations/src/service/webhooks.rs`, `crates/zid-server/src/api/cron/**`, `src/lib.rs`, `vercel.json`, `tests/integration/cron_cleanup.rs` | P2 | `cargo test -p zid-sessions`; `cargo test -p zid-integration-tests --test cron_cleanup`; `./scripts/prove-local.sh` (cron step) |
| P6 | Admin authorization and API-key integration auth; remove mTLS headers; integrations on by default | `crates/zid-server/src/api/admin.rs` (new), `src/extractors.rs`, `src/api/integrations.rs`, `src/deployment.rs`, `src/lib.rs`, `crates/zid-integrations/src/{types.rs,traits.rs,service/mod.rs}`, `crates/zid-storage/src/column_families.rs`, `Dockerfile.vercel`, `crates/zid-prove/src/suites/admin.rs` (new) | P5 | `cargo test -p zid-server`; `cargo test -p zid-integrations`; `./scripts/prove-local.sh` with `ADMIN_IDENTITY_IDS` set by the script |
| P7 | Event bridges, outbox, `/cron/webhooks` drain, polling endpoint and bounded storage-backed SSE; remove `tokio::spawn` retries and the in-memory SSE registry | `crates/zid-server/src/events.rs` (new), `src/state.rs`, `src/api/integrations.rs`, `src/api/cron/**`, `src/lib.rs`, `crates/zid-integrations/src/service/**`, `vercel.json`, `crates/zid-prove/src/suites/events.rs` (new) | P6 | `cargo test -p zid-integrations`; `cargo test -p zid-server`; `./scripts/prove-local.sh` (revoke a machine, then poll and receive the event, and the cron drain posts to a local webhook sink) |
| P8 | Per-identity rate limits, CAS-backed global counters, lazy loading | `crates/zid-policy/src/{rate_limit.rs,engine.rs}`, `crates/zid-server/src/extractors.rs`, `src/middleware.rs` | P2, P6 | `cargo test -p zid-policy`; `cargo test -p zid-server`; `./scripts/prove-local.sh` |

```mermaid
flowchart LR
  P1 --> P2 --> P3
  P4 --> P3
  P2 --> P5 --> P6 --> P7
  P2 --> P8
  P6 --> P8
```

P1 and P4 can run in parallel. After P2, P3 and P5 can run in parallel.
Done means:

- all eight pieces are merged,
- `vercel.json` lists three crons (cleanup, webhooks, rotate-signing-key),
- both prove-local runs pass,
- every row of the table in section 1 points to a route or job.

## Decisions

| # | Decision | Alternative not taken |
|---|---|---|
| D1 | `zid-server` is the only service; `zid-bin`, `zid-client`, `zid-prove` and `tests` stay separate as clients and tooling | Fold the clients into the server: they hold user keys and must run on the user's device |
| D2 | Events are published after commit, and a publish failure is logged, not fatal | Same-batch transactional outbox (follow-up) |
| D3 | Webhooks go through a storage outbox drained by a per-minute cron, with no inline delivery | Inline first attempt (adds latency and is not guaranteed after the response) |
| D4 | Polling endpoint is the contract; SSE is bounded and resumable | Unbounded SSE (cut off by the duration limit and tied to one instance) |
| D5 | Integration auth uses hashed API keys issued by admins | Signed client JWTs (can be added later), mTLS headers (forgeable on Vercel) |
| D6 | Admins come from the `ADMIN_IDENTITY_IDS` allowlist, must be self-sovereign and must have authenticated recently | Static admin bearer secret, or a new role store |
| D7 | Cleanup and key rotation run on idempotent, budgeted cron routes | In-process timers |
| D8 | Every backend sits under `EncryptedStorage`; RocksDB data is migrated to encrypted form | Keep plaintext RocksDB (two behaviors, two suites) |
| D9 | `STORAGE_BACKEND` selects the backend, with inference from `DATABASE_URL` as fallback | Inference only |
| D10 | Vercel runs Postgres only; RocksDB is refused at startup when `VERCEL` is set | Mounted volumes (not available) |
| D11 | No separate custody service now; an escrow vault, if brought over, runs as its own Vercel service with its own database and KEK | One process holding both the auth keys and the vault KEK |

## Needs the user

- Vercel plan: per-minute crons need Pro (D3).
- Set `ADMIN_IDENTITY_IDS` in the Vercel project once P6 lands.
- Set the OAuth provider env vars to turn on Google, X and Epic.

## Build notes

Choices made while building, one line each, with the phase that made them.

- P1: the suite lives in `zid_storage::conformance` (`kv`, `typed` and
  `sealed` checks) behind `cfg(any(test, feature = "testing"))`. Besides
  `kv_backend_conformance!`, a second macro, `storage_conformance!`, runs the
  typed checks on a `Storage` that is not built on a `KvBackend` (the legacy
  `RocksDbStorage` and both `AnyStorage` variants until P3). Expanded tests
  run on a 4-thread Tokio runtime so the one-winner checks race for real.
- P1: the legacy key-migration checks moved into the `sealed` group, so they
  now run on every backend; only the two-instance migration race stays a
  memory-only test.
- P4: `STORAGE_BACKEND` values are case-insensitive. The Vercel guard covers
  RocksDB whether it was selected or inferred (no `DATABASE_URL`), and an
  explicit `STORAGE_BACKEND` wins over `DATABASE_URL`. `memory` checks
  `RUN_MODE` itself (`dev`/`development`), so `--generate-key` enables it.
- P4: `zid-server --migrate` reads only the storage variables (no
  `SERVICE_MASTER_KEY` needed) and is a no-op with a log line on RocksDB and
  memory until P3 adds the RocksDB format migration.
- P4: `ZID_STORAGE=rocksdb ./scripts/prove-local.sh` builds zid-server with
  `--features rocksdb` and runs without any container; it is binary mode only.
- P2: the byte-level CAS replaced the old `Some`-to-`Some` one in place
  (`KvBackend::compare_and_swap` now takes `Option`s). The typed layer keeps
  `Storage::compare_and_swap` for replacements and adds
  `Storage::compare_and_swap_entry` with `Option`s, plus
  `Storage::scan_page`, which returns a `ScanPage { entries, next }`. The
  cursor is the backend's stored key, so hashed-key families page in hash
  order and a page may hold fewer entries than its limit; callers loop until
  `next` is `None`. A whole family is paged with the prefix `&()` (empty
  bincode). The trait has slow but correct defaults, so the legacy
  `RocksDbStorage` (which overrides the CAS atomically) works until P3.
- P3: `RocksDbBackend` runs every RocksDB call on Tokio's blocking pool and
  takes one process-wide write lock for every write (not only conditional
  ones), so a plain `put` can never slip between a compare-and-swap's read
  and write. Backend names come from `KvBackend::backend_name` (`memory`,
  `postgres`, `rocksdb`).
- P3: the plaintext reader is `rocksdb_impl::LegacyRocksDb` (crate-private,
  read-only); `RocksDbStorage` is gone from the public API and
  `AnyStorage` is a type alias for `EncryptedStorage`. The migration copies
  only column families of the current schema (older ones were already
  dropped on every start by the old opener) and seals rows with the same
  codec as every other backend. A legacy directory is recognised by the
  missing `zid_meta` column family, so detection never writes to it.
- P3: the migration runs when the server opens the directory, not in
  `--migrate`, because it needs `SERVICE_MASTER_KEY` (desktop:
  `server_master.key`).
- P5: paged cleanup is one helper, `zid_storage::sweep`, used by every
  family. A run stopped by the budget (`CLEANUP_BUDGET_SECS`, default 50)
  reports `complete: false`; the next run starts from the beginning again
  (no stored cursor), which is enough because removed rows are gone. The
  `/cron/cleanup` schedule stays hourly as already deployed; the rotation
  cron runs daily at 03:30 UTC.
- P5: signing keys live in a `KeyRing` reloaded every 60 s and on a kid
  newer than the current key (at most once a second, so made-up kids cannot
  force storage scans). A key's validity comes from epochs alone: the
  newest non-retired key signs; an older one verifies until its successor
  is `access_token_ttl + 120 s` old, and is then removed by cleanup. The
  legacy `Rotating` status and `expires_at` are ignored. New keys are stored
  under `epoch:{n:020}` with `put_if_absent`, so racing instances store one
  key per epoch; rows keyed by `key_id` from earlier releases still load.
- P5: used (rotated) refresh tokens are kept until they expire, revoked ones
  for `REVOKED_TOKEN_RETENTION_SECS` after `revoked_at`. Wallet nonces and
  email tokens are still read whole (short-lived, small), to stay out of the
  files the email work owns. Without `CRON_SECRET` the in-process loop runs
  both cron jobs every 5 minutes.
- P6: API keys are stored under `SHA-256(key)` in `integration_api_keys`
  (a hashed-key family, so the stored key is `HMAC(lookup key, SHA-256)`;
  the sealed value holds only the SHA-256, never the secret), with a
  per-service index `integration_api_keys_by_service` for rotation. A
  rotation caps the old keys' lifetime at `min(grace_seconds, 24 h)`;
  registering a service issues its first key in the same call.
- P6: `IntegrationService.client_cert_fingerprint` stays in the stored
  record (all zeros for new services) so existing rows keep decoding;
  `integration_services_by_cert` is no longer read or written and the
  cleanup cron empties it. Admin settings live in
  `DeploymentConfig.admin`; a bad UUID in `ADMIN_IDENTITY_IDS` fails
  startup. Admin sign-in age is measured from the session's creation (a
  refresh does not renew it).
- P6: the proof's admin suite needs a fresh identity id the server trusts:
  `prove-local.sh` generates one, sets it in `ADMIN_IDENTITY_IDS` and passes
  it as `ZID_PROVE_ADMIN_IDENTITY_ID`; the suite registers it, then runs
  every admin route (it disables and re-enables the email suite's managed
  identity and forces one signing-key rotation). Without the variable it
  only checks that admin routes refuse a normal session.
- P7: the outbox is its own family, `webhook_outbox` keyed
  `(due_at BE, service_id, event_id)`, and `webhook_delivery_log` keeps the
  last outcome per `(service_id, event_id)` as before. A drain claims a row
  by compare-and-swap that sets a 120 s lease, so concurrent drains never
  deliver a row twice and a drain that dies mid-delivery is retried after
  the lease (at-least-once; receivers dedupe on `X-ZeroAuth-Event-Id`).
  The outcome (remove, or re-queue at the backoff time) is one batch.
- P7: per-namespace sequences moved from memory to `event_sequences`,
  advanced by compare-and-swap, so every instance numbers events the same
  way. Polling and the stream therefore take a `namespace` parameter;
  services with an empty namespace filter name the namespace they read.
  The stream polls storage every 2 s and closes after `SSE_MAX_SECONDS`
  with a `retry` hint.
- P7: session events carry no namespace; the bridge reads it from the
  stored session, falling back to the identity's personal namespace.
  `TokenFamilyRevoked` and `AllSessionsRevoked` map to `SessionRevoked`.
- P7: webhooks must be `https://`; `WEBHOOK_ALLOW_HTTP_LOOPBACK=true`
  (refused on Vercel) also accepts `http://` loopback URLs, which
  `prove-local.sh` uses for its sink. The proof revokes a session (not a
  machine) to raise the event: it needs no second device.
- P7: without `CRON_SECRET` the in-process loop drains webhooks every
  minute; cleanup and rotation stay at five minutes.
- P8: request limits reuse the stored fixed windows of the per-IP login
  limits that landed alongside (`IpWindow` rows in `ip_rate_limits`, CAS
  updates, ended windows removed by the cleanup cron): `request:<ip>` for
  the global per-IP limit in the middleware and `identity:<id>` for the
  per-identity limit, which `AuthenticatedUser` (and so `AdminUser`)
  checks after validating the token. `PolicyEngine::check_*_rate_limit` are
  now async and fail closed on a storage error. The startup scan
  (`initialize`, `PersistentRateLimiter`) is gone; old rows of
  `rate_limits` are no longer read.
- P8: login routes are not counted again per identity: the login limiter
  that landed with the rate-limit security fixes already limits attempts
  per account and per IP. A per-identity 429 carries `Retry-After` and
  `X-RateLimit-Reset` set to the full window (an upper bound).
