# What zero sign in establishes for operator billing

**Decision: production operator actions stay locked.** zero sign in proves a
holder's identity to its own verifier. It does not establish which billing
account that identity owns, and it grants no operator permission. The
production shell therefore mounts no operator API, and the live billing routes
stay unmounted.

## Upstream evidence (source read at pinned revisions, no live calls)

- **zauth**
  [`74fc51d`](https://github.com/cypher-asi/zauth/tree/74fc51d4057b1d4560aea3e5c69bd7084ad83bfe),
  the service behind zero sign in. `crates/zid-sessions/src/service/tokens.rs`
  and `types.rs` sign **EdDSA (Ed25519)** access tokens with a `kid`. Claims:
  `iss`, `sub` (the identity UUID), array `aud`, `iat`, `nbf`, `exp`, `jti`,
  `machine_id`, `namespace_id`, `session_id`, `scope`, `capabilities`,
  `revocation_epoch`. `nbf = iat`; the default lifetime is 900 seconds.
  `crates/zid-server/src/config.rs` defaults the audience to **`zero-vault`**,
  not a billing audience. Session introspection checks the token and session
  state; `active: true` is not an authorization decision for billing.
- **zid**
  [`0306b58`](https://github.com/cypher-asi/zid/tree/0306b58522edc741119690490d10105472d97cdc),
  which zauth wraps. Its machine certificates and capabilities are device
  cryptography rights, not billing roles. zero sign in uses zauth; there is no
  separate zid login.
- **zOS**
  [`9d22474`](https://github.com/cypher-asi/zos/tree/9d2247473ea188740cce3d8d6eaa751de2ef4c04).
  `crates/zos-auth` gets `user_id` from the bearer-authenticated
  `/api/users/current` response. That is a remote lookup, not an offline token
  contract, and nothing shows it equals the zauth `sub`.

## What zpay verifies today

- `crates/z-billing-service/src/auth.rs` accepts RS256 JWTs from the configured
  JWKS, or a designated HS256 shared-secret token, and maps `id`/`sub` to a
  native `UserId`. `src/compat/auth.rs` accepts the compatibility `id`. Neither
  is the zauth Ed25519 verifier, and neither checks an operator claim.
- `X-Admin-Key` is a shared service secret. `X-Admin-Id` and
  `X-Service-Name` are caller-supplied audit labels, not permissions.
- `src/console_identity.rs` (unit tests only, never mounted) verifies a token
  shaped like zauth's against the public RFC 8032 test key, a fixed clock and a
  sample non-billing audience. It resolves `(issuer, namespace, subject)` through
  an independent fixture table to exactly one native account and Stripe
  customer, and denies missing, duplicate or conflicting bindings. It returns a
  holder record, never a permission. Run
  `cargo test --offline --locked -p z-billing-service --lib console_identity`.

## Required before release

1. **A billing-specific session.** An agreed issuer, a billing audience (never
   accept `zero-vault` tokens), trusted key rotation, revocation and freshness
   checks, and a cookie scoped to the billing origin with CSRF protection.
2. **An authoritative holder mapping.** An owned record from
   `(issuer, namespace, subject)` to one existing native account and its
   customer in the intended Stripe account and mode, unique in both directions.
   Matching by email or UUID coincidence is not acceptable.
3. **A server-side operator grant.** Checked for every action and target,
   scoped to environment, revocable, and denied when missing, expired or
   unavailable. Neither identity, Pro status, machine capabilities nor a UI
   flag is this grant.

The fixture console models these checks with local credentials only; see
[operator-console-run.md](operator-console-run.md).
