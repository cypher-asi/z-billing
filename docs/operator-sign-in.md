# zero sign in on the operator console

The operator console at `https://zpay.zero.tech/operator` signs operators in
with **zero sign in**, the sign-in served by zauth (zauth.zero.tech, which
wraps zid). This page records how the sign-in screen mirrors zauth, how an
existing zero sign in session signs an operator in automatically, the
cross-site redirect flow (authorization code with PKCE, off until zauth
supports it), and why it works the way it does. Every token is still checked
the same way; see [operator-identity.md](operator-identity.md).

| Before | After | zauth.zero.tech (reference) |
|---|---|---|
| ![Before](images/operator-sign-in-before.png) | ![After](images/operator-sign-in-after.png) | ![zauth](images/zauth-sign-in-reference.png) |

## The look

The locked and loading screens are zauth's signed-out shell (`AuthLayout`):
one bordered card on the dark page, the wordmark at the top, the step at the
bottom, a footnote row, and from 768px up the decorative grid, glow and mark
panel. Fields, the block primary button, the spinner and the alert dot are
zauth's, on the ZUI dark theme with the cyan accent and the Inter typeface.

- **Sources** (read, not depended on): zauth `web/src` at
  [`3330f42`](https://github.com/cypher-asi/zauth/tree/3330f42497df634fc48985e8824795c0c5cecf72/web/src)
  (`auth.css`, `styles.css`, `components/AuthLayout.tsx`, `Wordmark.tsx`,
  `Field.tsx`, `Button.tsx`, `Alert.tsx`) and ZUI
  ([`cypher-asi/zui`](https://github.com/cypher-asi/zui) at `9e3d587`, the
  commit zauth pins): `styles/tokens.css`, `themes.css` and the Button, Input,
  Heading, Text and Spinner modules. Both are MIT.
- **Why mirrored, not imported.** ZUI is not published to npm; zauth installs
  it from a GitHub tarball, and it ships TypeScript source and CSS modules
  that need Vite to build. The console has no bundler and no install step
  (vendored React 18 UMD, an offline integrity-checked build, a strict CSP),
  and zauth runs React 19. So the tokens and rules are copied by hand into
  the `.zid` section of `operator-app/src/assets/style.css`, with ZUI's
  module classes named `zui-*`. Only the sign-in and loading screens carry
  `.zid`; the workflow catalog keeps its own styles.
- **Font.** Inter 5.3.1 from `@fontsource/inter` (the package zauth uses),
  latin subset, weights 400 to 700, vendored with npm integrity and per-file
  sha512 in `operator-app/vendor/provenance.json` like React. The CSP gains
  `font-src 'self'`; `vercel.json` serves the four faces as fingerprinted
  immutable assets.
- **Name.** The display name is exactly `zero sign in`, lowercase. zauth
  uppercases its wordmark and art caption, so that transform is turned off
  for the name. The footer reads "zero sign in by zero.tech" (zauth: "zid by
  zero.tech").
- **Left out on purpose.** zauth's method tabs (Keys on this device, Email,
  Wallet), OAuth buttons and sign-up links: zpay does not create zero sign in
  sessions itself, so its one step is the token.

## Automatic sign-in

On each page load (`startConsole` in `operator-app/src/assets/app.js`):

1. **The cookie session.** `GET /operator/api/session` with the console's
   HttpOnly `access_token` cookie, as before. A pass loads the catalog;
   nothing else is read.
2. **zauth's stored session.** If that locks (401, 403 or no answer), the
   console reads `localStorage["zid.session"]` on its own origin. When the
   value has zauth's shape and an unexpired access token, the console sends it
   **once** as `POST /operator/api/session` with `Authorization: Bearer`, with
   no prompt. The server verifies it exactly like any zero sign in token
   (EdDSA via JWKS, issuer, audience `z-billing`, at most 900 seconds,
   introspection) and then checks `OPERATOR_IDENTITY_IDS`. On 200 it sets the
   cookie and the catalog loads.
3. **Otherwise the sign-in screen**, with a notice that says why. On this
   screen only, the console sends one `GET /operator/api/sign-in` to learn
   whether the redirect flow is configured (below); if it is, the screen
   offers "Continue with zero sign in" above the token form.

| Stored `zid.session` | Requests | Screen |
|---|---|---|
| Missing, unreadable, not zauth's shape, or a token that is not a JWT | 1 GET, 1 GET options | Sign in, no notice |
| `expiresAt` passed (or within 10 seconds) | 1 GET, 1 GET options | Sign in, "session has expired" |
| Token refused by zero sign in (401) | 1 GET, 1 POST, 1 GET options | Sign in, "did not accept this token" |
| Signed in, not in `OPERATOR_IDENTITY_IDS` (403) | 1 GET, 1 POST, 1 GET options | Sign in, "not an authorized operator" |
| zero sign in unreachable (503) | 1 GET, 1 POST, 1 GET options | Sign in, "could not be checked right now" |
| Valid, operator | 1 GET, 1 POST, 1 GET catalog | The console |

Nothing is retried. zpay never writes a token: the exchanged token lives only
in the HttpOnly cookie, and a stored session that was refused is left alone
(zpay cannot refresh it; zauth can). **Sign out** removes `zid.session` from
zpay's origin, as zauth's own sign-out does, and clears the cookie with
`DELETE /operator/api/session`. The automatic step runs once per page load,
not after a sign-out or a mid-session lock.

The sign-in form's "Access token" field takes a raw access token or a whole
`zid.session` value (the JSON zauth stores); an expired or malformed value is
refused locally and nothing is sent.

### The token format

Exactly zauth's (`web/src/session/storage.ts` at `3330f42`): key
`zid.session`, JSON

```json
{"accessToken":"<jwt>","refreshToken":"…","sessionId":"<uuid>","machineId":"<uuid>","expiresAt":1800000000000,"method":"email","signedInAt":1799999940000}
```

accepted by zauth's `isSession` rule: four string fields and a numeric
`expiresAt` (milliseconds since the epoch); `method` and `signedInAt` are not
required. zpay reads only `accessToken` and `expiresAt`.

## Why zpay reads `zid.session` on its own origin

zauth gives other sites no way to read its session today (checked at zauth
`3330f42` and against the live zauth.zero.tech):

- **Storage is origin-bound.** The session is in `localStorage` on
  `zauth.zero.tech`. Browsers never let `zpay.zero.tech` read another
  origin's localStorage.
- **No shared cookie.** zauth sets no cookie at all, on `.zero.tech` or
  elsewhere; its API takes bearer tokens only.
- **No cross-site redirect.** Sign-in's `returnTo` accepts only paths inside
  the zauth app.
- **No silent auth by frame.** zauth sends `frame-ancestors 'none'` and
  `X-Frame-Options: DENY`.
- **No cross-origin API.** A CORS preflight from `https://zpay.zero.tech` to
  `https://zauth.zero.tech/v1/auth/refresh` gets no
  `Access-Control-Allow-Origin` (`CORS_ALLOWED_ORIGINS` does not list zpay).
- **One audience per server.** zauth issues `JWT_AUDIENCE` (default
  `zero-vault`) for every token; zpay accepts only `z-billing`.

So the console reads zauth's exact key and structure where a browser lets it:
zpay.zero.tech's own localStorage. Anything that leaves a zero sign in session
there signs the operator in with no prompt, and no zpay-specific token format
exists to migrate later. Signing in across sites is the redirect flow below.

## Cross-site sign-in: the redirect flow

For "signed in at zauth.zero.tech, open zpay, already in", zpay uses a
redirect flow shaped like OAuth 2.0's authorization code grant with PKCE
(RFC 6749, RFC 7636): zpay sends the operator to zauth, zauth returns them
only to one exact allowlisted URL on zpay.zero.tech, and zpay's server
exchanges the one-time code for a short-lived `z-billing` token. zpay's side
is built and **off by default**; zauth's side is being built against the
contract below.

### Decisions

- **Redirect flow, not a shared cookie or CORS** (COO9's decision). zauth
  sets no `.zero.tech` cookie and does not widen `CORS_ALLOWED_ORIGINS` for
  zpay. The only thing that crosses sites is a top-level navigation carrying
  a one-time code bound to a PKCE challenge.
- **zpay's server runs the protocol (backend for frontend).** It makes
  `state` and the PKCE verifier, keeps them in a short-lived HttpOnly cookie,
  takes the callback and exchanges the code server to server. The code,
  verifier and token never reach JavaScript.
- **Built on the earlier sign-in branch.** This work starts from
  `aura/zpay-sign-in-like-zauth-5faa1642` (the zauth look and the
  `zid.session` read), so both land together or in order.
- **Same-site storage stays as a fallback.** The `zid.session` read above
  stays. Order on each load: the cookie session (where the redirect flow
  lands), then `zid.session` on zpay's own origin, then the sign-in screen,
  which offers the redirect when it is configured and always keeps the token
  form.
- **Off by default.** Until zauth supports the flow and zpay's settings are
  set, `GET /operator/api/sign-in` answers `{"redirect": false}` and the
  sign-in screen is exactly as before.

### How it runs

```mermaid
sequenceDiagram
  participant B as Browser
  participant Z as zpay.zero.tech
  participant A as zauth.zero.tech
  B->>Z: GET /operator/api/sign-in/start
  Z-->>B: 303 to /oauth/authorize (code_challenge, state) + state cookie
  B->>A: GET /oauth/authorize?...
  A-->>B: sign in (or reuse the zauth session)
  A-->>B: 303 to the exact redirect_uri?code&state
  B->>Z: GET /operator/api/sign-in/callback?code&state
  Z->>A: POST /v1/oauth/token (code, code_verifier)
  A-->>Z: {access_token (aud z-billing, <=900 s)}
  Z->>A: JWKS + introspection (as for every token)
  Z-->>B: 303 /operator + access_token cookie
```

### Contract (shared with the zauth implementation)

**The client.** `client_id` `zpay-operator`: a public client (no secret),
PKCE `S256` required, exactly one redirect URI:

```
https://zpay.zero.tech/operator/api/sign-in/callback
```

Tokens issued to it carry `aud: ["z-billing"]` and live at most 900 seconds.

**zpay's routes** (`crates/z-billing-service/src/handlers/operator_sign_in.rs`;
all answers `Cache-Control: no-store`; none needs a session):

| Route | Answer |
|---|---|
| `GET /operator/api/sign-in` | `200 {"redirect": true}` when configured, else `{"redirect": false}` |
| `GET /operator/api/sign-in/start` | Configured: sets the state cookie and answers `303` to `ZERO_SIGN_IN_AUTHORIZE_URL?response_type=code&client_id=…&redirect_uri=…&code_challenge=…&code_challenge_method=S256&state=…`. Not configured: `303 /operator?sign_in=unavailable` |
| `GET /operator/api/sign-in/callback?code=…&state=…` (or `?error=…&state=…`) | Success: `303 /operator` with the console's `access_token` cookie. Otherwise `303 /operator?sign_in=<reason>` |

- `state` and the verifier are 32 random bytes each, base64url without
  padding (the verifier is 43 characters); `code_challenge` is
  base64url(SHA-256(verifier)).
- **State cookie:** `__Host-zpay-sign-in=<state>.<verifier>; Path=/;
  Max-Age=600; HttpOnly; Secure; SameSite=Lax`. `__Host-` stops another
  `*.zero.tech` site from planting one (login CSRF); `Lax` lets it ride
  zauth's cross-site top-level redirect back. Every callback clears it, so it
  works once.
- **Callback checks, in order:** flow configured; exactly one state cookie;
  query `state` equals the cookie's (constant-time); then zauth's `error`, if
  any; then a `code` of at most 2048 characters.
- **Code exchange:** `POST ZERO_SIGN_IN_TOKEN_URL` (default
  `AUTH_BASE_URL/v1/oauth/token`), `application/x-www-form-urlencoded`:
  `grant_type=authorization_code`, `code`, `redirect_uri`, `client_id`,
  `code_verifier`. 10 second timeout, no redirects followed, at most 64 KiB
  read. The `200` answer must hold a non-empty `access_token` (and
  `token_type` `Bearer`, when present).
- **The token is then checked like every zero sign in token** (EdDSA via
  JWKS, issuer, audience `z-billing`, at most 900 seconds, introspection) and
  against `OPERATOR_IDENTITY_IDS`. Only then is the `access_token` cookie set,
  exactly as `POST /operator/api/session` sets it.

**Outcomes** (`sign_in` values; the console shows each as a notice on the
sign-in screen and removes it from the address bar):

| `sign_in` | When |
|---|---|
| `cancelled` | zauth returned `error=access_denied` |
| `invalid_request` | State cookie missing, expired or doubled; `state` mismatch; no `code`; any other zauth `error` |
| `not_signed_in` | The token endpoint answered 400 or 401, or the token failed verification (signature, issuer, audience, lifetime, revoked session) |
| `not_an_operator` | Signed in, not in `OPERATOR_IDENTITY_IDS` |
| `unavailable` | Not configured, zauth unreachable or another status, or an unreadable answer |

Failures are logged with the reason only, never the code, verifier, state or
token.

### What zauth has to add

1. **Client registry** with `zpay-operator` as above: public, PKCE `S256`
   required, the one exact redirect URI, audience `z-billing`.
2. **`GET https://zauth.zero.tech/oauth/authorize`** taking `response_type=code`,
   `client_id`, `redirect_uri`, `code_challenge`, `code_challenge_method=S256`
   and `state`. An unknown client, a redirect URI that is not an exact match,
   or a missing or non-`S256` challenge shows an error page and **never
   redirects**. Otherwise the user signs in (or reuses their zauth session),
   then zauth redirects to the redirect URI with `code` and the same `state`,
   or with `error=access_denied&state=…` if they cancel.
3. **`POST https://zauth.zero.tech/v1/oauth/token`**, server to server (no
   CORS needed), form-encoded as above. The code is single use, lives about 60
   seconds and is bound to the client, the redirect URI and the challenge;
   `S256(code_verifier)` must equal the challenge. It answers
   `{"access_token": "…", "token_type": "Bearer", "expires_in": <=900}`, an
   EdDSA token with `aud: ["z-billing"]` on a real session so introspection
   works. Errors follow RFC 6749 (`400 invalid_grant`, `invalid_request`,
   `401 invalid_client`).
4. **The same issuer and keys** as zpay's `AUTH_BASE_URL` / `AUTH_ISSUER`.

### Browser run

Checked in headless Chromium against the real billing service (PostgreSQL,
loopback) and a stand-in zauth that serves JWKS, introspection,
`/oauth/authorize` (refusing anything but the exact client, redirect URI and
an `S256` challenge) and `/v1/oauth/token` (checking `S256(code_verifier)`):

| zauth outcome | Lands on |
|---|---|
| Approves an operator | The live catalog; the address bar is `/operator` |
| `error=access_denied` | Sign in, "Sign in was cancelled at zero sign in." |
| Approves a non-operator | Sign in, "not an authorized operator" |
| Flow not configured | Sign in exactly as before, no redirect button; `/start` answers `303 /operator?sign_in=unavailable` |

![The sign-in screen with the redirect configured](images/operator-sign-in-redirect.png)

### Turning it on

zpay's settings, prepared as `ZAUTH_REDIRECT_SIGN_IN` in
`crates/z-billing-service/src/settings.rs`: set
`PRODUCTION.zero_sign_in_redirect` to it and ship (all three required; any
invalid one keeps the flow off and is logged by name):

| Setting | Value |
|---|---|
| `ZERO_SIGN_IN_AUTHORIZE_URL` | `https://zauth.zero.tech/oauth/authorize` (https only; http only for localhost; no query or fragment) |
| `ZERO_SIGN_IN_CLIENT_ID` | `zpay-operator` |
| `ZERO_SIGN_IN_REDIRECT_URI` | `https://zpay.zero.tech/operator/api/sign-in/callback` |
| `ZERO_SIGN_IN_TOKEN_URL` | Optional; default `AUTH_BASE_URL/v1/oauth/token` |

plus `AUTH_BASE_URL` (`https://zauth.zero.tech`; `AUTH_ISSUER` matching its
`JWT_ISSUER`) and `OPERATOR_IDENTITY_IDS` ([operator-identity.md](operator-identity.md)). No
Vercel route changes: `/operator/api/*` already reaches the billing function.

## Tests

- `operator-app/signin.test.mjs`: zauth's key and shape; token present (one
  bearer POST, no prompt, never written back), absent, expired, malformed,
  refused (401), not an operator (403), unavailable (503), a cookie session
  that already passes (storage never read), a network failure, pasted input,
  sign-out clearing the key, the sign-in options check, and each redirect
  outcome's notice.
- `crates/z-billing-service/tests/operator_sign_in.rs`: the redirect flow on
  the server against a stand-in zauth: options, start (off and on, PKCE
  parameters, cookie flags), a callback with good state, bad or missing
  state, cancel, a failed exchange (400, 5xx, unreachable, no token), a
  rejected token, a revoked session and a non-operator.
- `operator-app/test.mjs`: font provenance and its vendor directory, the CSP
  `font-src 'self'`, and `style.css` loading only the vendored faces.
- `tests/operator_packaging.py`: the packaged shell reaches the four fonts
  only as fingerprinted, allowlisted assets.
- `operator-app/e2e/test_browser.py`: the locked console shows the zero sign
  in screen and sends no actions.
