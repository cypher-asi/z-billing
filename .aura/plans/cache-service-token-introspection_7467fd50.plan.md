---
name: Cache service-token introspection
overview: Remember zauth's positive introspection answer for service-caller tokens for up to 60 s (never past the token's exp), so busy aura-gateway traffic stops hitting zauth's 100 req/min per-IP limit.
created_at: 2026-12-12T10:20:57Z
author: 5cdaf193b92ba73c01ecd5101a74e31e7da94abb4d6dfd85cad029f9a87d06e2
model: claude/claude-opus-5-5
machine: aura-rus879-5cda
todos:
- id: cache
  content: Add IntrospectionCache module with unit tests
  status: pending
- id: verify
  content: Add ZeroSignIn::verify_service and use it in ServiceAuth; unit tests with wiremock
  status: pending
- id: itest
  content: Integration test in tests/service_auth.rs counting introspection calls
  status: pending
- id: docs
  content: Document behaviour and Decision in docs/configuration.md; changelog if present
  status: pending
- id: ship
  content: cargo test --workspace, clippy, git_ship
  status: pending
---

# Cache service-token introspection

Remember zauth's positive introspection answer for service-caller tokens for up to 60 s (never past the token's exp), so busy aura-gateway traffic stops hitting zauth's 100 req/min per-IP limit.

## Todos

- [ ] Add IntrospectionCache module with unit tests
- [ ] Add ZeroSignIn::verify_service and use it in ServiceAuth; unit tests with wiremock
- [ ] Integration test in tests/service_auth.rs counting introspection calls
- [ ] Document behaviour and Decision in docs/configuration.md; changelog if present
- [ ] cargo test --workspace, clippy, git_ship

<!-- end of generated header: edit below -->

## Design

- New private module `crates/z-billing-service/src/zero_sign_in/` is avoided; instead a new module `src/introspection_cache.rs` holds `IntrospectionCache`: a `std::sync::Mutex<HashMap<[u8; 32], Entry>>` keyed by the SHA-256 of the token (raw tokens are not kept), with the identity and a `valid_until` unix second. Bounded at 1024 entries: on insert into a full map, expired entries are dropped first, then the entry that expires soonest.
- `ZeroSignIn` owns one cache and gains `verify_service(token, now, is_service_caller)`. It always runs the full offline check (signature, issuer, audience, time window), so an expired token is refused even if cached. For an identity that is a service caller it consults the cache before `POST /v1/auth/introspect`; after a positive answer it stores `valid_until = min(now + 60, exp)`. A negative answer, 401/403, 5xx, 429 or a network error returns before anything is stored.
- `ServiceAuth` (service endpoints) calls `verify_service` with `ServiceCallers::name_of`. Operator console paths keep calling `verify`, unchanged.
- Vercel: the cache is per instance and in memory only; cold starts begin empty, which is safe.

## Tests

- Unit tests in `introspection_cache.rs`: hit within TTL, miss at TTL, capped at the token's exp, identity mismatch misses, bound holds.
- Unit tests in `zero_sign_in.rs` against wiremock with an injected clock: same token introspected once within 60 s, again at 60 s; an expired token is refused without introspection; a revoked answer and a 429 are not cached; non-service identities are always introspected.
- Integration test in `tests/service_auth.rs`: repeated `/v1/usage/check` calls hit introspection once; revoked token hits it every time.

## Docs

- `docs/configuration.md`: describe the cache in "aura-gateway: calling zpay" and add a Decisions entry with the 60 s revocation trade-off. Fix the README's stale `AUTH_BASE_URL` default.
