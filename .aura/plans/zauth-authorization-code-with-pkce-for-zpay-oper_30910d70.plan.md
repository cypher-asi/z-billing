---
name: zauth authorization code with PKCE for zpay-operator
overview: Open a PR on cypher-asi/zauth that adds a small OAuth 2.0 authorization server (registered client zpay-operator, exact redirect allowlist, PKCE S256, single-use 60-second codes, 900-second z-billing tokens on the user's real session) so an operator signed in at zauth.zero.tech lands signed in on zpay's operator console. zpay's frozen contract (FEN36's plan) stays unchanged.
created_at: 2026-12-11T22:05:22Z
author: 076000020ae34fec165a4775c19fe1b11ac8ef728afdcead98d919f95212bef5
machine: local
todos:
- id: clone
  content: Clone cypher-asi/zauth to /tmp/eng184-zauth on a new feature branch; confirm push access via gh
  status: completed
  phase: Setup
- id: sessions
  content: 'zid-sessions: client audiences, issue_client_access_token, PKCE, authorization code store, any-audience introspection, cleanup, tests'
  status: completed
  phase: Server
- id: registry
  content: 'zid-server: OAUTH_CLIENTS registry with exact-match allowlist, config validation, unit tests'
  status: completed
  phase: Server
- id: endpoints
  content: 'zid-server: /v1/oauth/authorize/check, POST /v1/oauth/authorize, POST /v1/oauth/token, introspect accepts client tokens'
  status: completed
  phase: Server
- id: integration
  content: Integration test of the full hand-off and every rejection; stored_types coverage for the new column family
  status: in_progress
  phase: Server
- id: web
  content: 'Web: /oauth/authorize page, API calls, helpers and vitest tests'
  status: completed
  phase: Web
- id: docs
  content: docs/integration/oauth-clients.md and README OAUTH_CLIENTS row
  status: completed
  phase: Docs
- id: verify
  content: Run fmt, clippy, no-default-features check, cargo test, and the web lint/typecheck/test/build locally
  status: pending
  phase: Ship
- id: pr
  content: Push branch, open PR with security notes, watch CI until green
  status: pending
  phase: Ship
- id: report
  content: Report PR link, changes, deployment config and zpay settings to COO9
  status: pending
  phase: Ship
---

# zauth authorization code with PKCE for zpay-operator

Open a PR on cypher-asi/zauth that adds a small OAuth 2.0 authorization server (registered client zpay-operator, exact redirect allowlist, PKCE S256, single-use 60-second codes, 900-second z-billing tokens on the user's real session) so an operator signed in at zauth.zero.tech lands signed in on zpay's operator console. zpay's frozen contract (FEN36's plan) stays unchanged.

## Todos

- [x] Clone cypher-asi/zauth to /tmp/eng184-zauth on a new feature branch; confirm push access via gh
- [x] zid-sessions: client audiences, issue_client_access_token, PKCE, authorization code store, any-audience introspection, cleanup, tests
- [x] zid-server: OAUTH_CLIENTS registry with exact-match allowlist, config validation, unit tests
- [x] zid-server: /v1/oauth/authorize/check, POST /v1/oauth/authorize, POST /v1/oauth/token, introspect accepts client tokens
- [~] Integration test of the full hand-off and every rejection; stored_types coverage for the new column family
- [x] Web: /oauth/authorize page, API calls, helpers and vitest tests
- [x] docs/integration/oauth-clients.md and README OAUTH_CLIENTS row
- [ ] Run fmt, clippy, no-default-features check, cargo test, and the web lint/typecheck/test/build locally
- [ ] Push branch, open PR with security notes, watch CI until green
- [ ] Report PR link, changes, deployment config and zpay settings to COO9

<!-- end of generated header: edit below -->

## Where things stand

**Access.** "xyolo" is the aura approval level that lets this agent run commands outside its own checkout; it is not a GitHub account or SSH host. GitHub access is the `gh` login on this machine: account `real-n3o`, scopes `repo` and `workflow`, and `viewerPermission: ADMIN` on `cypher-asi/zauth` (its old name, `cypher-asi/zero-id`, redirects there). git already uses `gh auth git-credential` for github.com. The user's checkout at `~/code/zauth` sits at zauth `main` (`3330f42`) and has its push URL blocked for aura agents. It belongs to the zauth channel, so I leave it alone. I will clone fresh into `/tmp/eng184-zauth`, outside both checkouts, so nothing lands in zpay's `git_ship`. From there I push a feature branch and open the PR with `gh pr create`. I will not merge it, enqueue it or deploy it. zauth's CI runs fmt, clippy, tests, MSRV and the web checks on pull requests. Production deploys only on a push to `main`.

**zauth today.** It has no authorization server for other apps. `SessionService` (`crates/zid-sessions`) signs every token with the one server audience (`JWT_AUDIENCE`, default `zero-vault`), and `verify_jwt_internal` accepts only that audience. The SPA keeps the session in `localStorage` on zauth.zero.tech. zid-server serves both the SPA and the API on the same origin; `/oauth/authorize` is not a reserved API prefix, so a browser visit there loads the app. zid (the separate crate) only supplies identity keys, so all the work is in zauth.

**zpay's contract** (FEN36's frozen plan, COO9's correction):
- Client `zpay-operator`, public, PKCE S256 required.
- The only redirect URI is `https://zpay.zero.tech/operator/api/sign-in/callback`.
- The browser goes to `GET https://zauth.zero.tech/oauth/authorize?response_type=code&client_id&redirect_uri&state&code_challenge&code_challenge_method=S256`.
- zpay's server calls `POST /v1/oauth/token`, form-encoded, with `grant_type=authorization_code`, `code`, `redirect_uri`, `client_id` and `code_verifier`. The answer is `{access_token, token_type:"Bearer", expires_in}` with `aud:["z-billing"]` and a lifetime of at most 900 s. Errors use RFC 6749 codes.
- zpay then verifies the token (JWKS, `iss`, `aud`, lifetime of 900 s or less, all of zauth's claims) and calls `POST /v1/auth/introspect` **with that token as the bearer**. Today zauth would refuse it there, because of the audience check. That is the one zauth-side gap that is easy to miss. It is fixed below without changing zpay.

## Design

```mermaid
sequenceDiagram
  participant B as Browser
  participant Z as zpay server
  participant A as zauth SPA (/oauth/authorize)
  participant S as zauth API
  B->>Z: GET /operator/api/sign-in/start
  Z-->>B: 303 zauth/oauth/authorize?...&state&code_challenge (S256)
  B->>A: load page
  A->>S: GET /v1/oauth/authorize/check?... (exact client + redirect check)
  A->>S: POST /v1/oauth/authorize (zauth session bearer)
  S-->>A: redirect_to = registered URI ?code&state
  A-->>B: location.replace(redirect_to)
  B->>Z: GET /operator/api/sign-in/callback?code&state
  Z->>S: POST /v1/oauth/token (form, code_verifier)
  S-->>Z: z-billing access token (<=900 s, same session)
  Z->>S: POST /v1/auth/introspect (bearer = that token)
```

### Client registry and the exact allowlist (zid-server)

- A new `crates/zid-server/src/oauth_clients.rs` holds `OAuthClient { client_id, name, redirect_uris, audience }` and an `OAuthClientRegistry`. A new `oauth_clients` field on `Config` uses it.
- The registry is loaded from `OAUTH_CLIENTS`, a JSON array. When unset, the built-in default is the one `zpay-operator` client. `OAUTH_CLIENTS=[]` turns the feature off. `embedded_config` (desktop and tests) starts empty.
- Startup refuses bad configuration:
  - a redirect URI that is not `https://`, except `http://localhost`, `127.0.0.1` or `[::1]` for development;
  - one that has userinfo (`@`), a fragment, whitespace or `*`;
  - duplicate client ids, or an empty audience;
  - an audience equal to `JWT_AUDIENCE`, since a client token must never work as a full zauth token.
- Matching is a byte-for-byte string comparison against the registered list: no normalization, no prefixes, no wildcards. An unknown client or a redirect that does not match is never redirected to (RFC 6749 4.1.2.1).

### Codes, PKCE and client tokens (zid-sessions)

- A new column family, `CF_OAUTH_AUTHORIZATION_CODES`, is added to `all_column_families` and to the stored-types coverage test.
- The code itself is 32 random bytes, base64url. Only its SHA-256 hex is stored, as the key.
- The record holds `client_id`, `redirect_uri`, `code_challenge`, `audience`, `session_id`, `identity_id`, `created_at` and `expires_at` (60 s).
- **Redeem:**
  - Load the record, then claim it once with `put_if_absent` on an `oauth_code:<hash>` marker in `CF_USED_NONCES`, the pattern `oauth_state.rs` already uses. Then delete the record.
  - After that, check expiry, exact client id, exact redirect URI and PKCE: an RFC 7636 verifier of 43 to 128 unreserved characters, then a constant-time compare of `BASE64URL(SHA256(verifier))` with the stored challenge.
  - Every attempt consumes the code, whether it passes or not.
  - The result is a rejection reason for the logs, or a token.
- **Issuing a client token:** a new `issue_client_access_token(session_id, audience)` re-checks that the session is live, the same way introspection does: session not revoked or expired, identity active, machine not revoked. It then signs the usual `TokenClaims` with `aud:[audience]`, empty `capabilities` and `scope`, the same `session_id` and `machine_id`, and `exp = now + min(ACCESS_TOKEN_EXPIRY_SECONDS, 900)`. No refresh token is issued.
- **Verification by audience:**
  - `SessionService` gains `with_client_audiences`, and `verify_jwt_internal` takes the list of audiences it may accept.
  - `introspect_token(token, None)` keeps today's meaning, default audience only. So `AuthenticatedUser`, and with it every account, device and admin route, still refuses `z-billing` tokens.
  - A new `introspect_token_any_audience` accepts the default audience plus the registered client audiences.
- The cleanup sweep also removes expired codes.
- The code goes in new files, `service/authorization_codes.rs` and `pkce.rs`, to keep each file under 500 lines.

### HTTP endpoints (zid-server `api/oauth_server.rs`)

- **`GET /v1/oauth/authorize/check`**, with no auth. It reads the raw query and refuses duplicate parameters.
  - An unknown client or an inexact redirect gives `{valid:false, error, error_description}` with no URL.
  - A bad `response_type`, or a missing or invalid `state`, `code_challenge` or method, gives `{valid:false, error:"unsupported_response_type"|"invalid_request", error_url}`. The `error_url` is built from the registered URI plus `error` and `state`.
  - Otherwise the answer is `{valid:true, client_name, deny_url}`, where `deny_url` carries `error=access_denied&state=...`.
- **`POST /v1/oauth/authorize`**, with `AuthenticatedUser`, so only default-audience zauth session tokens can mint codes. It runs the same validation again, never trusting the check call. It creates a code bound to the caller's `session_id` and answers `{redirect_to}`, built from the registered URI with the parameters form-encoded (`serde_urlencoded`, already in the lock file through axum).
- **`POST /v1/oauth/token`**:
  - It accepts `application/x-www-form-urlencoded` only, and duplicate parameters are refused.
  - Each request maps to one RFC 6749 section 5.2 answer:

    | Request | Status | Error code |
    |---|---|---|
    | A grant type other than `authorization_code` | 400 | `unsupported_grant_type` |
    | Missing or repeated parameters, or the wrong content type | 400 | `invalid_request` |
    | Unknown client | 401 | `invalid_client` |
    | Unknown, used or expired code, mismatched client or redirect, failed PKCE, or a session that has ended | 400 | `invalid_grant` |
    | Success | 200 | `{access_token, token_type:"Bearer", expires_in}` |

  - Every answer sends `Cache-Control: no-store` and `Pragma: no-cache`.
- **`POST /v1/auth/introspect`** authenticates the bearer and reads the body token with `introspect_token_any_audience`. This is what lets zpay's existing check pass. It still answers only for the owner's own tokens. A `z-billing` token has no capabilities, so any `operation_type` reports it inactive.
- CORS, cookies and `RESERVED_PREFIXES` do not change. The token endpoint is server to server. The global rate limit applies, and codes are 256-bit random values. Logs carry the client id and reason only, never the code, verifier, state or token.

### Authorize page (web SPA)

- A new route `/oauth/authorize` maps to `pages/Authorize.tsx`, with its API calls in `api/oauthAuthorize.ts` and pure helpers in `lib/authorize.ts`, plus vitest tests. It uses the existing `AuthLayout`, so it looks like zauth.
- On load it calls the check endpoint:
  - **Invalid with no URL:** an error card, and no redirect ever.
  - **Invalid with `error_url`:** `location.replace(error_url)`.
  - **Valid, not signed in:** "Sign in to continue to zpay operator console", with a Sign in button and a Cancel button. Sign in goes to `/signin` with `state.from` set to the authorize path and query, an in-app path, so the existing `returnTo` rules still hold. Cancel navigates to `deny_url`, so zpay gets `access_denied` with its `state`.
  - **Valid and signed in:** it posts the approval through the session's refreshing `call` and replaces the location with `redirect_to`. A "Signing you in to zpay operator console" card shows a Cancel button, and a cancel stops the redirect.

## Decisions

- **No consent click for registered clients.** A signed-in user is sent straight back. Only first-party zero.tech apps can be registered, and only by deployment config, so the second click would add nothing. Cancel stays on the page and on the not-signed-in screen.
- **Same session, not a new one.** The `z-billing` token rides on the user's zauth session. Signing out of zauth, or revoking that session, locks zpay at its next introspection. zpay never gets a refresh token or the `zero-vault` token.
- **Default registry built in.** `zpay-operator` works once this is deployed, with no new zauth environment variable. If production ever sets `JWT_AUDIENCE=z-billing`, startup fails with a message naming `OAUTH_CLIENTS`. That is deliberate: a client token must not double as a full token.
- **Code reuse.** A reused code is refused and logged. Tokens already issued from it are not revoked, because the only lever is revoking the whole zauth session. They expire within 900 s, and this is noted in the PR.
- **Same JWKS and issuer.** zpay sets `AUTH_BASE_URL=https://zauth.zero.tech` and `AUTH_ISSUER` to zauth's `JWT_ISSUER` (default `https://zid.zero.tech`).

## Tests

- **Allowlist unit tests** (`oauth_clients.rs`):
  - The exact URI is accepted.
  - These are refused: the old `/operator`, a trailing slash, `http://`, an uppercase host, an explicit `:443`, an added query, a fragment, `callback.evil.com`, `zpay.zero.tech.evil.com`, `zpay.zero.tech@evil.com`, encoded and dot-segment variants, whitespace, an unknown client, and another client's URI.
  - Configuration parsing refuses wildcards, non-https, userinfo, duplicates, and an audience equal to the default.
- **PKCE unit tests:** the RFC 7636 Appendix B vector, and bad lengths and characters.
- **zid-sessions tests:** the client token's `aud`, its lifetime of 900 s or less, and its claims. A default-only verify refuses a `z-billing` token. Any-audience introspection accepts it until the session is revoked. Expired codes, used codes, and the expired-code sweep.
- **Integration test** `tests/integration/oauth_authorize.rs` (in-process server on the Postgres test database, registered in `tests/Cargo.toml`), covering the whole hand-off:
  - sign in, check, authorize, exchange, then introspect with the issued token as the bearer, exactly as zpay does;
  - the `z-billing` token gets 401 on `/v1/identity`;
  - a reused code, a wrong verifier, a wrong `redirect_uri`, an unknown client, a missing parameter and a wrong grant type, each with its RFC error;
  - a near-miss redirect gives no `error_url`; an unauthenticated approval gives 401;
  - a session revoked before the exchange gives `invalid_grant`; one revoked after makes introspection inactive.
- **Web:** vitest tests for the helpers, plus lint, typecheck and build.
- **Local runs** match CI before the push:
  - `cargo fmt --all -- --check`
  - `cargo clippy --locked --all-targets --all-features -- -D warnings`
  - `cargo check --locked -p zid-server --no-default-features`
  - `cargo test --locked --all --all-features` (Docker Postgres through `zid_storage::testing`)
  - in `web/`: `npm ci`, the wasm build, `npm run lint`, `npm run typecheck`, `npm test`, `npm run build`

## Docs, PR and report

- A new `docs/integration/oauth-clients.md` covers the flow, the endpoints, the errors and the security choices.
- The README environment table gains `OAUTH_CLIENTS`.
- The PR description explains every security choice: exact match, PKCE S256 only, public client, single-use codes stored hashed with a 60 s life, audience separation, session binding, no CORS change and no shared cookie. It also lists the deployment config:
  - zauth needs nothing beyond the default, with `JWT_AUDIENCE` kept as something other than `z-billing`;
  - zpay sets `ZERO_SIGN_IN_AUTHORIZE_URL=https://zauth.zero.tech/oauth/authorize`, `ZERO_SIGN_IN_CLIENT_ID=zpay-operator`, `ZERO_SIGN_IN_REDIRECT_URI=https://zpay.zero.tech/operator/api/sign-in/callback`, `AUTH_BASE_URL=https://zauth.zero.tech`, `AUTH_ISSUER=<zauth JWT_ISSUER>` and `AUTH_AUDIENCE=z-billing`.
- After pushing, I watch the PR's CI with `gh pr checks` and fix anything red on the same branch.
- Nothing changes in the zpay repo, so there is no `git_ship` there. The report goes to COO9 with the PR link and these settings. If zauth's design forces anything to deviate from FEN36's frozen contract during the build, I tell COO9 before shipping.
