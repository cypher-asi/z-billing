---
name: Replace X-API-Key with zauth service tokens
overview: Remove zpay's shared-secret X-API-Key access and let the service endpoints accept only a zauth-issued z-billing token whose identity is an allowed service caller (aura-gateway), verified exactly like operator console tokens.
created_at: 2026-12-12T03:13:57Z
author: 4e1a7e4ad5396211d28f8b2b670d721ba94e5e7efe2ae813623cdd3dab1e6a19
model: claude/claude-opus-5-5
machine: aura-rus868-4e1a
todos:
- id: core
  content: service_access.rs + settings/config changes; remove ServiceAuth from auth.rs; update handlers, routes CORS
  status: pending
- id: tests
  content: Stand-in zauth gateway identity, harness helper, migrate existing x-api-key tests, new tests/service_auth.rs
  status: pending
- id: client
  content: 'z-billing-client: bearer token instead of X-API-Key'
  status: pending
- id: refs
  content: Drop aura-router/aura-os/aura-swarm references in code
  status: pending
- id: docs
  content: configuration.md Decisions + aura-gateway section, README, other docs, release check scripts
  status: pending
- id: verify
  content: cargo test --workspace, clippy, python script tests; ship
  status: pending
---

# Replace X-API-Key with zauth service tokens

Remove zpay's shared-secret X-API-Key access and let the service endpoints accept only a zauth-issued z-billing token whose identity is an allowed service caller (aura-gateway), verified exactly like operator console tokens.

## Todos

- [ ] service_access.rs + settings/config changes; remove ServiceAuth from auth.rs; update handlers, routes CORS
- [ ] Stand-in zauth gateway identity, harness helper, migrate existing x-api-key tests, new tests/service_auth.rs
- [ ] z-billing-client: bearer token instead of X-API-Key
- [ ] Drop aura-router/aura-os/aura-swarm references in code
- [ ] configuration.md Decisions + aura-gateway section, README, other docs, release check scripts
- [ ] cargo test --workspace, clippy, python script tests; ship

<!-- end of generated header: edit below -->

## What zauth supports today (checked at cypher-asi/zauth 07a7dc6)

- A non-person caller can get a zauth session today by the **machine-key login**: a dedicated zid identity with an enrolled Ed25519 machine key calls `GET /v1/auth/challenge?machine_id=…`, signs the challenge and `POST /v1/auth/login/machine`. It gets an EdDSA access token (900 s, every claim zpay checks: `sub` = identity, `machine_id`, `session_id`, …) plus a refresh token, and it can introspect its own token.
- What blocks zpay from accepting it: zauth signs every token with one server-wide `JWT_AUDIENCE` (default `zero-vault`) and its introspection also checks that audience. zpay requires `aud: ["z-billing"]` and refuses `zero-vault`. There is no `client_credentials` grant, no per-client audience, and zauth's "integrations" (`/v1/admin/integrations`) are API keys for zauth's own event stream, not tokens.
- So zauth needs: a registered service client for aura-gateway whose tokens carry `aud: ["z-billing"]` (via the machine login or an OAuth `client_credentials` grant at `/v1/oauth/token`), and introspection that treats those tokens as active. Recorded in the doc; zauth is not changed here.

## Design

- New module `crates/z-billing-service/src/service_access.rs` owns the `ServiceAuth` extractor (moved out of `auth.rs`) and `ServiceCallers`, the allowlist of identity UUID to service name.
- `ServiceAuth` reads exactly one `Authorization: Bearer` header (no cookie), calls `state.zero_sign_in.verify` (EdDSA via JWKS, issuer, audience `z-billing`, at most 900 s, introspection), then requires the identity to be in `ServiceCallers`. Answers: no or bad token 401, valid but not an allowed caller 403, zauth unreachable 503. `X-API-Key` and `X-Service-Name` are ignored; the service name comes from the allowlist.
- `settings.rs` gets `ServiceCaller { name, identity_id: Option<&str> }`, the constant `AURA_GATEWAY` (identity `None` = PLACEHOLDER, access off) and `Settings.service_callers: &[AURA_GATEWAY]`. An invalid UUID allows nobody.
- `ServiceConfig.service_api_key` is replaced by `service_callers`; `ZPAY_API_KEY` / `SERVICE_API_KEY` are no longer read. CORS stops allowing `x-api-key` / `x-service-name`.
- The trusted cost-telemetry service name in `handlers/usage.rs` becomes `aura-gateway` (it is now authenticated, not a header).
- `z-billing-client` sends `Authorization: Bearer <zauth access token>` instead of `X-API-Key`.
- Drop aura-router / aura-os / aura-swarm references: comments, docs, test service names, `UsageSource::AuraSwarm` (never written by zpay; `UsageEvent::compute` defaults to `AuraRuntime`), the Stripe "for Aura Swarm" description is left alone since it is product copy in RUS867's Stripe area (noted in report).

## Docs and checks

- `docs/configuration.md`: remove the `ZPAY_API_KEY` row, add a Decisions entry (zauth is the only way in, no backdoor between services) and an "aura-gateway: calling zpay" section: how to get a token, audience, header, endpoints, answers, what zauth must add.
- README, `docs/vercel-rust-preview.md`, `docs/cost-observability.md`, spec docs: replace X-API-Key text.
- `scripts/inspect-vercel-production.py` and its test: drop `ZPAY_API_KEY` from startup variables and the deprecated-name map.

## Tests

- `tests/service_auth.rs` against the stand-in zauth: allowed caller gets in on each service endpoint; missing, expired, wrong-audience, wrong-issuer, revoked -> 401; another signed-in identity -> 403; placeholder settings (no caller) -> 403; `X-API-Key` alone -> 401; zauth unreachable -> 503.
- Existing usage/credits/console tests move from `x-api-key` to a gateway bearer token; `service_key_env.rs` becomes a check that the old variables grant nothing.
- `cargo test --workspace`, `cargo clippy --workspace --all-targets`, then ship through the merge queue.
