## What this adds

zauth becomes an OAuth 2.0 authorization server (RFC 6749 authorization code grant, RFC 7636 PKCE S256) for a short list of registered zero.tech apps. The first is zpay's operator console: an operator signed in at zauth.zero.tech who opens https://zpay.zero.tech/operator is signed in there without typing anything.

- **Registered client `zpay-operator`** (built-in default; `OAUTH_CLIENTS` overrides it, `none` turns it off): exactly one redirect URI, `https://zpay.zero.tech/operator/api/sign-in/callback`, PKCE S256, audience `z-billing`. Public client, no secret.
- **Web page `/oauth/authorize`**: checks the request.
  - Signed in: sent straight back with `code` and `state`.
  - Signed out: signs in, then returns to the same request.
  - Cancel: returns `error=access_denied&state=…`.
- **`GET /v1/oauth/authorize/check`** and **`POST /v1/oauth/authorize`** (Bearer: the user's zauth token) validate and approve. The approval stores a code and answers `{redirect_to}`.
- **`POST /v1/oauth/token`** (form, server to server): `grant_type=authorization_code`, `code`, `redirect_uri`, `client_id`, `code_verifier`. It returns `{access_token, token_type: "Bearer", expires_in}` with `Cache-Control: no-store`. Errors are RFC 6749's: `invalid_request`, `unsupported_grant_type`, `invalid_client` (401) and `invalid_grant`.
- **`POST /v1/auth/introspect`** also accepts app tokens, as bearer and in the body, so zpay can check on each request that the operator's zauth session is still active. No other route accepts them.
- **zid-sessions**:
  - `create_authorization_code` and `redeem_authorization_code`
  - client audiences and `introspect_token_any_audience`
  - a new column family, `oauth_authorization_codes`, swept by the cleanup cron (`authorization_codes_removed`)
- **Docs**: `docs/integration/oauth-clients.md` and a README row for `OAUTH_CLIENTS`.

## Security choices

- **Exact redirect URIs, no open redirect.** A redirect URI must equal a registered one byte for byte: no prefix, wildcard, normalization or case folding.
  - An unknown client or a near-miss URI is never redirected to, not even with an error (RFC 6749 4.1.2.1). The check answers without any URL, and the page shows an error.
  - Registered URIs must be `https` (plain `http` only for loopback) and have no userinfo, fragment, wildcard or dot segments. Anything else stops startup.
  - The page also refuses to navigate anywhere except the request's own `redirect_uri` plus a query.
- **PKCE S256 only.** `plain` and missing challenges are refused. The verifier is compared in constant time.
- **Codes**:
  - 32 random bytes, valid 60 s.
  - Single use across instances (an atomic `put_if_absent` marker). A failed redeem also burns the code.
  - Bound to the client, redirect URI, challenge and approving session.
  - Stored only as their SHA-256.
- **Audience separation.** The app token's `aud` is `["z-billing"]` only, with no capabilities or scope. Everything behind `AuthenticatedUser` still verifies `JWT_AUDIENCE` alone, so an app token cannot read or change the account or approve more codes. A client audience equal to `JWT_AUDIENCE` stops startup.
- **The user's zauth token and refresh token never leave zauth.** zpay gets a new, narrower token that lives `min(ACCESS_TOKEN_EXPIRY_SECONDS, 900)` seconds. Apps get no refresh token.
- **Same session, real revocation.** The app token carries the approving session's `session_id`. Signing out of zauth, revoking the session, freezing the identity or removing the device makes it inactive, and zpay locks at its next check. A session revoked between approval and exchange gets `invalid_grant`.
- **No CORS change and no shared cookie.** The token request is server to server, the page talks to zauth on its own origin, and zauth sets no cookie.
- **No consent click.** Only first-party apps can be registered, and only through deployment config, so a signed-in user goes straight back. Cancel stays on the page.
- **Known limit:** a replayed code is refused and logged, but a token already issued from it is not revoked; the only lever would be the whole zauth session. It expires within 900 s.
- Codes, verifiers and tokens are never logged.

## Deployment

- **zauth**: nothing to set; `zpay-operator` is in the default registry. Keep `JWT_AUDIENCE` different from `z-billing`; startup refuses otherwise. No database migration: codes live in the existing `zid_kv` table.
- **zpay** (already built on its side, off until these are set):
  - `ZERO_SIGN_IN_AUTHORIZE_URL=https://zauth.zero.tech/oauth/authorize`
  - `ZERO_SIGN_IN_CLIENT_ID=zpay-operator`
  - `ZERO_SIGN_IN_REDIRECT_URI=https://zpay.zero.tech/operator/api/sign-in/callback`
  - `AUTH_BASE_URL=https://zauth.zero.tech`
  - `AUTH_ISSUER=<zauth JWT_ISSUER, default https://zid.zero.tech>`
  - `AUTH_AUDIENCE=z-billing`

## Tests

- `crates/zid-server/src/oauth_clients_tests.rs`:
  - The exact URI is accepted.
  - 26 near misses are refused: the old `/operator`, a trailing slash, `http`, uppercase host or scheme, `:443`, a trailing dot, an added query, a fragment, `../`, percent-encoding, `zpay.zero.tech.evil.com`, `zpay.zero.tech@evil.com`, `callback.evil.com`, whitespace, and relative or scheme-relative URIs.
  - Another client's URI and unknown clients are refused.
  - Invalid registrations stop startup: wildcards, non-https, userinfo, fragments, dot segments, duplicates, unknown fields, and an audience equal to `JWT_AUDIENCE`.
- `crates/zid-server/src/api/oauth_server/params.rs`: fatal errors are never redirected, redirectable errors carry `state`, a missing or oversized `state` is refused, and repeated parameters are refused.
- `crates/zid-sessions/src/service/pkce.rs`: the RFC 7636 Appendix B vector, plus malformed verifiers and challenges.
- `crates/zid-sessions/src/tests/authorization_codes.rs`:
  - token claims and lifetime
  - single use, and every mismatch burns the code
  - expiry and the sweep
  - default verification refuses app tokens, and revocation ends them
  - a live session is required
- `tests/integration/oauth_authorize.rs` (real server on Postgres): the whole hand-off exactly as zpay calls it, then every refusal over HTTP.
- `tests/integration/stored_types/oauth_code_records.rs`: the new record round-trips sealed.
- Web: `authorizeRequest.test.ts`, `oauthAuthorize.test.ts`.

Run locally before opening:
- `cargo fmt --all -- --check`
- `cargo clippy --locked --workspace --all-targets [--all-features] -- -D warnings`
- `cargo test --locked --workspace [--all-features]`
- in `web/`: lint, typecheck, test and build

All pass.
