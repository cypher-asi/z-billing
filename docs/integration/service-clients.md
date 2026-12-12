# Service tokens for other zero.tech services (service clients)

A **service client** is a zauth identity that belongs to a service, not a
person, and signs in only to call one other service. The first and only one
is **aura-gateway**. It calls zpay's billing endpoints (`/v1/usage`,
`/v1/usage/check`, `/batch`, `/quote`, `/v1/credits/*-grant`) with
zauth tokens for zpay's audience, `z-billing`. The two services share no
secret. aura-gateway proves who it is to zauth with its own machine key, and
zpay checks the token against zauth's keys and introspection.

```mermaid
sequenceDiagram
  participant G as aura-gateway
  participant A as zauth
  participant P as zpay
  G->>A: GET /v1/auth/challenge?machine_id
  A-->>G: {challenge_id, challenge}
  G->>A: POST /v1/auth/login/machine {challenge_id, machine_id, signature, audience: "z-billing"}
  A-->>G: {access_token (aud z-billing, <= 900 s), refresh_token, session_id, expires_at}
  G->>P: POST /v1/usage/check (Authorization: Bearer access_token)
  P->>A: GET /.well-known/jwks.json (cached), POST /v1/auth/introspect
  A-->>P: {active: true, identity_id}
  Note over G,A: about 60 s before expiry
  G->>A: POST /v1/auth/refresh {refresh_token, session_id, machine_id}
  A-->>G: {access_token (aud z-billing), refresh_token, expires_at}
```

## The tokens

A service token is an ordinary zauth access token, signed by the same key
ring with the same issuer (`JWT_ISSUER`) and published at
`/.well-known/jwks.json`. Its claims are:

| Claim | Value |
|---|---|
| `aud` | `["<audience>"]`, the registered audience alone (`z-billing`); never `JWT_AUDIENCE` |
| `sub` | the service identity's UUID |
| `iss` | `JWT_ISSUER` |
| `iat` = `nbf`, `exp` | lifetime `min(ACCESS_TOKEN_EXPIRY_SECONDS, 900)` |
| `session_id`, `machine_id`, `namespace_id`, `jti`, `revocation_epoch` | as on every zauth token |
| `capabilities`, `scope` | `[]` |

The token rides on a real zauth session. Refresh keeps its audience, and
revoking the session, revoking the machine key or freezing the identity
ends it. zauth's account API (`AuthenticatedUser`) only accepts
`JWT_AUDIENCE`, so a service token works nowhere in zauth except
`POST /v1/auth/introspect`.

## Endpoints

### `POST /v1/auth/login/machine` with `audience`

This is the normal machine sign-in, with one optional field:

```json
{ "challenge_id": "…", "machine_id": "…", "signature": "<hex>", "audience": "z-billing" }
```

- `audience` names a registered service client's audience. The answer is the
  usual `{access_token, refresh_token, session_id, machine_id, expires_at}`,
  where the access token is a service token.
- If `audience` is absent or equal to `JWT_AUDIENCE`, this is a normal
  sign-in, exactly as before.
- **403 `FORBIDDEN`** is returned when the identity is not registered for
  that audience, when the entry is disabled, or when a registered service
  signs in without its audience. A registered service never gets a person's
  session, through this or any other sign-in method (email, OAuth, wallet).

The challenge is the usual one from `GET /v1/auth/challenge?machine_id=…`:
single use, signed with the machine key under
`SignaturePurpose::MachineChallenge`.

### `POST /v1/auth/refresh`

Unchanged. On a service session it returns a new service token of the same
audience and rotates the refresh token, with reuse detection: replaying a
spent refresh token revokes the token family. If the service is no longer
registered, or is disabled, it answers 403 and the refresh token is spent.
Sign in again after any refresh failure.

### `POST /v1/auth/introspect`

zpay sends the token as the bearer and in the body. The answer is
`{"active": true, "identity_id": "<sub>", …}` while the session is live and
the service is still registered, and `active: false` otherwise. Registered
services are not counted against the per-identity request limit
(1000/hour) on this route, because zpay introspects on every billing call.
The per-IP limit still applies.

## Registering a service: `SERVICE_CLIENTS`

`SERVICE_CLIENTS` is a JSON array, empty by default. Unset, empty or `none`
registers no service, and zauth behaves exactly as before:

```sh
SERVICE_CLIENTS='[{"client_id":"aura-gateway","identity_id":"<uuid>","audience":"z-billing"}]'
```

| Field | Meaning |
|---|---|
| `client_id` | `[a-z0-9-]`, unique; for logs |
| `identity_id` | the service's zauth identity; unique |
| `audience` | the only `aud` of its tokens; must differ from `JWT_AUDIENCE` |
| `disabled` | optional, default `false`; see below |

An invalid value stops startup. That covers a bad or duplicate id, a
duplicate identity, an empty or spaced audience, an audience equal to
`JWT_AUDIENCE`, unknown fields, or JSON that is not an array.

## Operator: creating aura-gateway's identity

The CLI is `zid-client` (`crates/zid-client`). Run it on a trusted machine:

```sh
cargo run -p zid-client -- --server https://zauth.zero.tech \
  create-service-identity --name aura-gateway --audience z-billing \
  --out aura-gateway.credential
```

This does the following:

- It creates a self-sovereign identity with one machine key (capabilities
  `AUTHENTICATE`, `SIGN`) through `POST /v1/identity`.
- It writes aura-gateway's credential to a new file with mode 0600. The file
  is an env file with three settings: `ZAUTH_IDENTITY_ID`, `ZAUTH_MACHINE_ID`
  and the secret `ZAUTH_MACHINE_KEY`, the machine's 32-byte zid key seed as
  64 hex digits.
- It prints the `identity_id`, the `machine_id` and the `SERVICE_CLIENTS`
  entry.

The identity's Neural Key only authorizes the creation and is then dropped.
The credential is the only secret, and only aura-gateway should hold it.

Then, in order:

1. **zauth:** add the printed entry to `SERVICE_CLIENTS`, keeping any other
   entries, and redeploy.
2. **aura-gateway:** set `ZAUTH_URL=https://zauth.zero.tech` and the three
   settings from the file (`ZAUTH_MACHINE_KEY` as a secret), then delete the
   file.
3. **zpay:** set `AURA_GATEWAY.identity_id` in
   `crates/z-billing-service/src/settings.rs` to the `identity_id`.

To check a deployment, with the three settings in the environment or the
file passed with `--credential-file`, run the following. It prints the access
token, its session and expiry, and never the refresh token:

```sh
cargo run -p zid-client -- --server https://zauth.zero.tech \
  service-token --audience z-billing
```

Until step 1 the identity is an ordinary one. Any session it opens in that
window is never active once it is registered.

## Using the credential (aura-gateway)

1. Read `ZAUTH_IDENTITY_ID`, `ZAUTH_MACHINE_ID` and `ZAUTH_MACHINE_KEY`.
2. Derive the machine key with zid (the rev zauth pins):
   `derive_machine_keypair(NeuralKey::from_bytes(seed), identity_id, machine_id, 0, caps)`.
   `caps` must include `SIGN`; capabilities do not change the key bytes.
3. Sign in as above.
4. Keep one token in memory.
5. Refresh it about 60 s before `expires_at`.
6. On any refresh error, or a 401 from zpay, sign in again once.

`crates/zid-client/src/commands/service.rs` (`ServiceCredential`, `sign_in`)
is a complete reference.

## Cutting a service off, and rotation

- **Disable it:** set `"disabled": true` on its entry and redeploy. Its tokens
  become inactive at zpay's next introspection, refresh and sign-in are
  refused, and it still cannot get a person's session. Prefer this over
  removing the entry. A removed entry also ends its tokens, but the identity
  becomes an ordinary one that its credential can sign in to.
- **Rotate:** create a new service identity, switch `SERVICE_CLIENTS`,
  aura-gateway and zpay to it, then disable the old entry.

## Security choices

- **A machine-key sign-in instead of an OAuth `client_credentials` grant.**
  zauth machine keys are zid ML-DSA-87 keys, and JOSE has no algorithm for
  them, so an RFC 7523 `private_key_jwt` assertion would need a format of
  our own. The challenge flow already gives single-use, server-chosen
  nonces on every instance. It has a client (`zid-client`) and yields a
  real session with refresh rotation and every revocation lever.
- **Registration is deployment config, reviewed like code,** as with
  `OAUTH_CLIENTS` and zpay's allowlist. Nothing in a request can make an
  identity a service.
- **Service sessions are marked in their own column family,
  `service_sessions`** (session id → identity, audience, expiry), swept with
  the session. `Session` is not changed, so stored sessions keep decoding.
- **Audience separation:** a service token never carries `JWT_AUDIENCE`.
  zpay refuses `zero-vault` tokens, and zauth refuses `z-billing` tokens
  everywhere except introspection.
