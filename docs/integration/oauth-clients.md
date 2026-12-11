# Signing in to other zero.tech apps (OAuth clients)

zauth is an OAuth 2.0 authorization server for a short list of registered
zero.tech apps. A user signed in at zauth who opens such an app is signed in
there without typing anything: the app sends the browser to zauth, zauth
sends it back with a one-time code, and the app's server trades the code for
a short-lived access token issued for that app alone.

The first and only registered app is **zpay's operator console**
(`https://zpay.zero.tech/operator`), client `zpay-operator`, audience
`z-billing`.

It follows RFC 6749 (authorization code grant) and RFC 7636 (PKCE, S256
only), for public clients: no client secret.

```mermaid
sequenceDiagram
  participant B as Browser
  participant Z as zpay server
  participant A as zauth
  B->>Z: GET /operator/api/sign-in/start
  Z-->>B: 303 zauth /oauth/authorize?response_type=code&client_id&redirect_uri&state&code_challenge&code_challenge_method=S256
  B->>A: GET /oauth/authorize (web page)
  A-->>B: page asks GET /v1/oauth/authorize/check
  Note over B,A: not signed in: sign in here, then back to this page
  B->>A: POST /v1/oauth/authorize (Bearer: the user's zauth token)
  A-->>B: {redirect_to: redirect_uri?code&state}
  B->>Z: GET /operator/api/sign-in/callback?code&state
  Z->>A: POST /v1/oauth/token (form: grant_type, code, redirect_uri, client_id, code_verifier)
  A-->>Z: {access_token (aud z-billing, <= 900 s), token_type: Bearer, expires_in}
  Z->>A: POST /v1/auth/introspect (on each request: is the session still active?)
```

## Endpoints

### `GET /oauth/authorize` (web page)

The page zpay redirects to. Parameters: `response_type=code`, `client_id`,
`redirect_uri`, `state`, `code_challenge`, `code_challenge_method=S256`.

- **Unknown client or inexact redirect URI:** the page shows an error and a
  link to zauth's home. It never redirects.
- **Other invalid parameters** (with a registered client and its exact
  redirect URI): the page shows an error and offers to return to the app
  with `error=…&state=…`.
- **Signed out:** "Sign in to continue", with Sign in (back to this page
  afterwards) and Cancel.
- **Signed in:** approves at once and replaces the location with the
  redirect URI plus `code` and `state`. No consent click: only first-party
  apps can be registered, and only by deployment config.
- **Cancel:** the redirect URI with `error=access_denied` and `state`.

### `GET /v1/oauth/authorize/check`

The same query. No authentication.

| Status | Body |
|---|---|
| 200 | `{client_id, client_name, deny_url}` |
| 400 | `{error: "invalid_request", error_description}`: unknown client, a redirect URI that is not exactly registered, or a repeated parameter. No URL. |
| 400 | `{error, error_description, error_url}`: a registered client and exact URI, but `response_type` is not `code` (`unsupported_response_type`), or `state` (at most 512 characters), `code_challenge` or `code_challenge_method=S256` is missing or malformed (`invalid_request`). |

### `POST /v1/oauth/authorize`

`Authorization: Bearer <the user's zauth access token>`, JSON body with the
same six parameters. The check is repeated. On success, 200
`{redirect_to}`: the redirect URI with `code` and `state`. 401 without a live
zauth session. A token issued to an app (`z-billing`) cannot approve.

### `POST /v1/oauth/token`

Server to server, `application/x-www-form-urlencoded`:
`grant_type=authorization_code`, `code`, `redirect_uri`, `client_id`,
`code_verifier`. Answers carry `Cache-Control: no-store`.

| Status | Body |
|---|---|
| 200 | `{access_token, token_type: "Bearer", expires_in}` |
| 400 | `invalid_request`: not a form, a missing or repeated parameter |
| 400 | `unsupported_grant_type`: anything but `authorization_code` |
| 401 | `invalid_client`: unknown `client_id` |
| 400 | `invalid_grant`: unknown, used or expired code; another client or redirect URI than the authorize request; `S256(code_verifier)` does not match; the zauth session ended |

The access token is a normal zauth EdDSA JWT (same issuer, same
`/.well-known/jwks.json`) with `aud: [<client audience>]`, empty
`capabilities` and `scope`, the user's `sub`, and the `session_id` of the
zauth session that approved it. It lives `min(ACCESS_TOKEN_EXPIRY_SECONDS,
900)` seconds. No refresh token is issued; the app sends the user through
the flow again.

### `POST /v1/auth/introspect` for app tokens

An app checks its token with the token itself as the bearer and in the body
(`{"token": …}`), as zpay does. This route, and only this route, accepts app
audiences. Once the zauth session is revoked or expired, the identity frozen
or the device removed, the token is refused (401).

## Security choices

- **Exact redirect URIs.** A redirect URI must equal a registered one byte
  for byte: no prefixes, wildcards, normalization or case folding. Registered
  URIs must be `https` (plain `http` only for a loopback host), with a
  lowercase host and no userinfo, fragment, wildcard or dot segments. An
  unknown client or a near-miss URI is never redirected to, not even to
  report the error (RFC 6749 4.1.2.1), so zauth is no open redirector. The
  page also refuses to navigate anywhere that is not the request's own
  redirect URI plus a query.
- **PKCE S256 required.** `plain` is refused. The code is bound to the
  challenge; an intercepted code is useless without the verifier, which only
  zpay's server has.
- **Codes.** 32 random bytes, single use across every instance (an atomic
  marker in `used_nonces`; a failed attempt also burns the code), valid for
  60 seconds, bound to client, redirect URI, challenge and session, and
  stored only as their SHA-256. Expired ones are removed by the cleanup cron
  (`authorization_codes_removed`).
- **Audience separation.** App tokens carry only the app's audience. zauth's
  own API (everything behind `AuthenticatedUser`) verifies its own
  `JWT_AUDIENCE` only, so an app token cannot read or change the account. An
  app audience equal to `JWT_AUDIENCE` stops startup.
- **The user's zauth token never leaves zauth.** The app gets a new,
  narrower token; never the `zero-vault` token or a refresh token.
- **Same session.** The app token rides on the user's zauth session: signing
  out of zauth, revoking the session or removing the device locks the app at
  its next introspection.
- **No CORS change, no shared cookie.** The token request is server to
  server; the page calls zauth on its own origin. zauth sets no cookie.
- **Known limit.** A reused code is refused and logged, but a token already
  issued from it is not revoked; it expires within 900 seconds.

## Configuration

zauth: nothing to set for zpay; the default registry has `zpay-operator`.
`JWT_AUDIENCE` must not be `z-billing` (startup fails if it is). No database
migration: codes live in the existing `zid_kv` table. To change the registry,
set `OAUTH_CLIENTS`:

```
OAUTH_CLIENTS='[{"client_id":"zpay-operator","name":"zpay operator console","redirect_uris":["https://zpay.zero.tech/operator/api/sign-in/callback"],"audience":"z-billing"}]'
```

`OAUTH_CLIENTS=none` turns the authorization server off.

zpay (billing service):

| Variable | Value |
|---|---|
| `ZERO_SIGN_IN_AUTHORIZE_URL` | `https://zauth.zero.tech/oauth/authorize` |
| `ZERO_SIGN_IN_CLIENT_ID` | `zpay-operator` |
| `ZERO_SIGN_IN_REDIRECT_URI` | `https://zpay.zero.tech/operator/api/sign-in/callback` |
| `ZERO_SIGN_IN_TOKEN_URL` | unset (defaults to `AUTH_BASE_URL/v1/oauth/token`) |
| `AUTH_BASE_URL` | `https://zauth.zero.tech` |
| `AUTH_ISSUER` | zauth's `JWT_ISSUER` (default `https://zid.zero.tech`) |
| `AUTH_AUDIENCE` | `z-billing` |
