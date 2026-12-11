# How operators are authorized

The operator console at `https://zpay.zero.tech/operator` asks the billing
service `GET /operator/api/session` before it shows anything. zpay answers it
from two independent checks:

1. **Identity: zero sign in.** The caller presents a zero sign in access token,
   and zpay verifies it.
2. **Permission: the operator grant.** The verified identity must be listed in
   zpay's own `OPERATOR_IDENTITY_IDS` for this environment.

Signing in never makes someone an operator by itself, and nothing in the token
(`scope`, `capabilities`), the account's plan or the browser can grant it.

## Session check answers

| Status | Body | Meaning |
|---|---|---|
| 200 | `{"mode":"live","identityVerified":true,"operatorAuthorized":true,"identityId":"<uuid>"}` | Verified zero sign in session holding the operator grant |
| 401 | `{"error":"not_signed_in","identityVerified":false,"operatorAuthorized":false}` | No token, or a token that is malformed, forged, expired, revoked, or for another issuer or audience |
| 403 | `{"error":"not_an_operator","identityVerified":true,"operatorAuthorized":false}` | Signed in, but the identity is not in `OPERATOR_IDENTITY_IDS` |
| 503 | `{"error":"sign_in_unavailable","identityVerified":false,"operatorAuthorized":false}` | zero sign in keys or introspection could not be reached; nothing is authorized |

Every answer is `Cache-Control: no-store`. The route is always mounted
(`crates/z-billing-service/src/handlers/operator_session.rs`).

## One rule for every operator route

The `Operator` extractor in `src/operator_access.rs` does both checks, and
**every** operator-facing route takes it, with the same 401/403/503 answers:

- `GET`, `POST` and `DELETE /operator/api/session` (the redirect sign-in
  routes under `/operator/api/sign-in` need no session; their callback runs
  the same two checks before it sets the cookie)
- `GET /operator/api/workflows` and `POST /operator/api/actions/:id`, the live
  console ([operator-console-live.md](operator-console-live.md))
- `/operator/billing-check` and its POSTs, the Stripe test-mode page
  ([operator-stripe-modes.md](operator-stripe-modes.md))

There is no other way to be an operator: no proxy secret, no designated
account setting (`BILLING_CHECK_ACCOUNT_ID` and `BILLING_LIVE_*` are no longer
read), and no `AUTH_COOKIE_SECRET` session. A new operator route must take
`Operator` as an argument.

## How a token is verified

zero sign in is served by zauth, which wraps zid. `src/zero_sign_in.rs`
verifies its access tokens the way zauth issues them (read at zauth
[`9fbd871`](https://github.com/cypher-asi/zauth/tree/9fbd8717a60b4cb4b3c2e90921fe02704319fd28)):

- **Where the token comes from:** exactly one `Authorization: Bearer` header,
  or else exactly one non-empty `access_token` cookie. The console sends
  cookies only. Two tokens, or an empty one, count as not signed in.
- **Signature:** `EdDSA` (Ed25519) only, with a `kid` found in
  `AUTH_BASE_URL/.well-known/jwks.json` (`kty: OKP`, `crv: Ed25519`). Keys
  are cached for an hour and refreshed on an unknown `kid`, at most five
  fetches a minute.
- **Issuer:** `iss` must equal `AUTH_ISSUER`, or `AUTH_BASE_URL` without a
  trailing slash when `AUTH_ISSUER` is unset.
- **Audience:** the `aud` array must contain `AUTH_AUDIENCE` (default
  `z-billing`) and must not contain `zero-vault`, zauth's default audience. If
  `AUTH_AUDIENCE` is itself `zero-vault`, every token is refused.
- **Freshness:** `iat <= nbf < exp`, a lifetime (`exp - iat`) of at most 900
  seconds, `nbf` no more than 30 seconds in the future, and `exp` still ahead.
- **Shape:** every zauth claim is present; `sub`, `session_id`, `machine_id`
  and `namespace_id` are UUIDs; `jti` is not empty.
- **Revocation:** after the local checks pass, zpay calls
  `POST AUTH_BASE_URL/v1/auth/introspect` with the token. The session must be
  `active` and belong to the token's `sub`. A 401 or 403 from zauth means not
  signed in; any other failure means unavailable.

The verified identity is the token `sub`, the zero sign in identity UUID.

**Not accepted for operators:** zOS self-signed HS256 tokens (the
`AUTH_COOKIE_SECRET` path). They carry no audience, live for a year and are
signed with a secret other services share, so they cannot prove an operator
session. Legacy RS256 tokens are not accepted either. Both still work on the
routes that accepted them before; this change does not touch those routes.

## How the operator grant works

`OPERATOR_IDENTITY_IDS` is a comma-separated list of zero sign in identity
UUIDs, set per environment on the billing service:

```
OPERATOR_IDENTITY_IDS=3f1c...-....,9a2b...-....
```

- Unset or empty: nobody is an operator; every signed-in caller gets 403.
- Any entry that is not a UUID: the whole list is refused and logged, and
  nobody is an operator, so a typo can never widen access.
- Revoking: remove the identity and redeploy. Revoking the person's zero sign
  in session also locks them out at the next check, because every check
  introspects the session.
- Scope: the grant is read from the environment the service runs in, so
  production, preview and local runs each have their own list.

## Environment variables

| Variable | Needed | Default | Purpose |
|---|---|---|---|
| `AUTH_BASE_URL` | Yes, for production | `https://zid.zero.tech` | Where zero sign in (zauth) serves `/.well-known/jwks.json` and `/v1/auth/introspect` |
| `AUTH_ISSUER` | Only if zauth's `JWT_ISSUER` differs from `AUTH_BASE_URL` | `AUTH_BASE_URL` | Expected `iss` |
| `AUTH_AUDIENCE` | Only if not `z-billing` | `z-billing` | Expected entry in `aud`; must match zauth's `JWT_AUDIENCE`; never `zero-vault` |
| `OPERATOR_IDENTITY_IDS` | Yes | none (nobody) | Operator grant: zero sign in identity UUIDs |
| `AUTH_COOKIE_SECRET` | No | none | Not used for operator sessions; only for the existing zOS HS256 routes |
| `ZERO_SIGN_IN_AUTHORIZE_URL`, `ZERO_SIGN_IN_CLIENT_ID`, `ZERO_SIGN_IN_REDIRECT_URI` | Only for the redirect sign-in | none (off) | zauth's authorize page, `zpay-operator`, and `https://zpay.zero.tech/operator/api/sign-in/callback`; all three turn on "Continue with zero sign in" ([operator-sign-in.md](operator-sign-in.md#cross-site-sign-in-the-redirect-flow)) |
| `ZERO_SIGN_IN_TOKEN_URL` | No | `AUTH_BASE_URL/v1/oauth/token` | Where the redirect sign-in exchanges its code |

## What production still needs

Until these are in place, the production session check answers 401 (no token
reaches zpay) or 503 (the default `AUTH_BASE_URL` does not resolve), and the
console stays locked.

1. **A reachable zero sign in deployment.** Neither `zid.zero.tech` nor
   `auth.zero.tech` resolves today. Set `AUTH_BASE_URL` (and `AUTH_ISSUER` if
   it differs) to the zauth deployment that signs operators in.
2. **A billing audience.** That deployment must issue tokens whose `aud` is
   `AUTH_AUDIENCE` (`z-billing` by default). zauth issues one audience per
   server (`JWT_AUDIENCE`, default `zero-vault`), and `zero-vault` tokens are
   refused here.
3. **Token lifetime of 900 seconds or less** (zauth's default
   `ACCESS_TOKEN_EXPIRY_SECONDS`).
4. **`OPERATOR_IDENTITY_IDS`** with the identity UUIDs of the people who should
   operate billing.

The token reaches zpay.zero.tech through `POST /operator/api/session` (a
bearer token exchanged for an `HttpOnly` `access_token` cookie) or the
console's token form, and the console accepts `mode: "live"` and loads the
live catalog. See
[operator-console-live.md](operator-console-live.md#getting-the-zero-sign-in-token-to-zpayzerotech)
for what the zero sign in side must provide for a seamless flow.

## Still out of scope

- **Acting for other accounts.** The operator's identity is used as their own
  native account (the account whose user ID is the identity UUID). The
  console cannot select another holder. `src/console_identity.rs` (unit tests
  only) models a richer identity-to-account binding; nothing mounted uses it.
- **Per-action grants.** The grant is one console-wide permission. Actions that
  need narrower rights must check them themselves.

## Upstream evidence (source read, no live calls to zauth)

- **zauth** `crates/zid-sessions/src/service/tokens.rs` signs EdDSA tokens with
  a `kid` and verifies with issuer and audience; `crates/zid-sessions/src/types.rs`
  defines the claims; `crates/zid-server/src/config.rs` defaults `JWT_ISSUER`
  to `https://zid.zero.tech` and `JWT_AUDIENCE` to `zero-vault`;
  `crates/zid-server/src/api/sessions.rs` serves the JWKS (`OKP`/`Ed25519`) and
  introspection, which requires the token itself as the bearer.
- **zid** is wrapped by zauth; its machine capabilities are device rights, not
  billing roles. There is no separate zid login.
- **zOS** `crates/zos-auth` signs users in at `zosapi.zero.tech`, a different
  token contract from zauth's.
