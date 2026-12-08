---
name: zero sign in operator session
overview: Verify zero sign in (zauth) access tokens in z-billing-service, check a server-side operator allowlist, and mount GET /operator/api/session so it answers 200 for operators, 401 when not signed in and 403 for signed-in non-operators.
created_at: 2026-12-08T22:47:21Z
author: 4b1fee9e688b139cdb71ccedcb1c9986f640574dcc8e5bd9e3c115b146d5c9f1
model: claude/claude-opus-5-5
machine: aura-rus726-4b1f
todos:
- id: verifier
  content: Add src/zero_sign_in.rs EdDSA verifier with JWKS cache, introspection and unit tests
  status: pending
- id: grants
  content: Add operator grants (OPERATOR_IDENTITY_IDS), AUTH_ISSUER config, Operator extractor
  status: pending
- id: route
  content: Mount GET /operator/api/session with 200/401/403/503 answers
  status: pending
- id: itests
  content: Integration tests with wiremock for operator, not signed in, not operator, unavailable
  status: pending
- id: docs
  content: Update docs/operator-identity.md, README env table and console docs
  status: pending
- id: ship
  content: cargo test/clippy, ship through merge queue
  status: pending
---

# zero sign in operator session

Verify zero sign in (zauth) access tokens in z-billing-service, check a server-side operator allowlist, and mount GET /operator/api/session so it answers 200 for operators, 401 when not signed in and 403 for signed-in non-operators.

## Todos

- [ ] Add src/zero_sign_in.rs EdDSA verifier with JWKS cache, introspection and unit tests
- [ ] Add operator grants (OPERATOR_IDENTITY_IDS), AUTH_ISSUER config, Operator extractor
- [ ] Mount GET /operator/api/session with 200/401/403/503 answers
- [ ] Integration tests with wiremock for operator, not signed in, not operator, unavailable
- [ ] Update docs/operator-identity.md, README env table and console docs
- [ ] cargo test/clippy, ship through merge queue

<!-- end of generated header: edit below -->

## Findings

- zauth signs EdDSA (Ed25519) access tokens with a `kid`, publishes keys at `/.well-known/jwks.json` (`kty: OKP`, `crv: Ed25519`, `x`), issues `aud` as an array with a single server-configured audience (default `zero-vault`), issuer default `https://zid.zero.tech`, 900 s lifetime. `POST /v1/auth/introspect` (bearer = the token itself) reports `active` and so catches revoked sessions.
- Neither `zid.zero.tech` nor `auth.zero.tech` resolves from here, so where production zero sign in runs is something only the user can tell us.
- The console fetches `/operator/api/session` same-origin with cookies and no Authorization header. `api.js` currently requires `mode: "fixture"`, so the frontend needs a follow-up (not in this change; ENG128 owns the console JS).

## Design

- New module `src/zero_sign_in.rs`: `ZeroSignIn` verifier built from config. Checks alg EdDSA, known `kid` from a cached JWKS (refresh on miss, rate-limited), signature, issuer (`AUTH_ISSUER`, default `AUTH_BASE_URL`), audience `AUTH_AUDIENCE` (never `zero-vault`), `iat <= nbf < exp`, lifetime at most 900 s, time window with an injected clock and 30 s skew on `nbf` only, UUID `sub`/`session_id`. Then introspects the token at zauth for revocation. Outcome: `SignedIn { identity_id }`, or `NotSignedIn`, or `Unavailable` (keys or introspection unreachable).
- New module `src/operator_access.rs`: `OperatorGrants` parsed from `OPERATOR_IDENTITY_IDS` (comma-separated zero sign in identity UUIDs). Any invalid entry makes the whole list deny everyone (fail closed) and is logged. An `Operator` extractor combines token lookup (Bearer header, else one `access_token` cookie), verification and the grant, so later workflow/action routes can reuse it.
- New handler `handlers/operator_session.rs`, always mounted: `GET /operator/api/session` returns `200 {mode:"live", identityVerified:true, operatorAuthorized:true, identityId}`, `401 {error:"not_signed_in"}`, `403 {error:"not_an_operator", identityVerified:true, operatorAuthorized:false}`, `503 {error:"sign_in_unavailable"}`, all `Cache-Control: no-store`.
- zOS HS256 tokens (`AUTH_COOKIE_SECRET`) are not accepted for operator sessions: no audience, year-long expiry, shared secret.

## Tests

Unit tests in `zero_sign_in.rs` with the RFC 8032 test key and a fixed clock (signature, kid, alg, issuer, audience, zero-vault, times, claims). Integration test `tests/operator_session.rs` with wiremock serving JWKS and introspection: operator 200, no token 401, bad token 401, revoked 401, non-operator 403, empty allowlist 403, keys unavailable 503.

## Docs

Rewrite `docs/operator-identity.md` (how operators are authorized, env vars, what production still needs), update README env table and console docs that say no operator API is mounted.
