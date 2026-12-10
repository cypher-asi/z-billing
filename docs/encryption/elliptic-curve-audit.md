# Elliptic-curve audit (post-quantum)

Every place zauth, and the zid crate it pins, uses elliptic-curve
cryptography. For each one: how exposed it is to an attacker with a
quantum computer, and the fix we recommend. Shor's algorithm solves the
elliptic-curve discrete logarithm, so every item below breaks once a
cryptographically relevant quantum computer exists. An item is
"harvest now" when traffic or data recorded today can be broken later.

Checked against zauth `main` at `7ce1fc0e` and zid `fb62b6e`.

## Summary

- **zid has no elliptic curves.** All identity, managed-identity and machine
  keys in zauth come from zid, so they are ML-DSA-87 and ML-KEM-1024.
- **All elliptic-curve use is in zauth itself**, in four live areas:
  access tokens, email/password login (OPAQUE), wallet sign-in and outbound
  TLS. There are also some unused dependencies and stale docs.
- **Wallet sign-in is accepted as non-PQ.** The user decided that Solana and
  Ethereum wallet sign-in stay as they are for now. They are an accepted,
  deliberately non-post-quantum external sign-in method and are not part of
  the migration. Every other curve use that zauth controls gets a
  post-quantum replacement.

| # | Area | Curve | Risk | Harvest now | Status |
|---|------|-------|------|-------------|--------|
| 1 | Session access tokens (JWT) | Ed25519 | High: tokens can be forged | No | Migrate to ML-DSA-87 |
| 2 | Email/password login (OPAQUE) | ristretto255 | High: offline password guessing | Yes | Migrate (hybrid with ML-KEM-1024) |
| 3 | Wallet sign-in | secp256k1, Ed25519 | High: account takeover | No | Accepted, non-PQ by decision |
| 4 | Outbound TLS key exchange | X25519, P-256 | High: stored data exposed | Yes | Migrate to X25519MLKEM768 |
| 5 | Leftovers | Ed25519 (unused) | None at runtime | No | Remove |

Not elliptic-curve, but just as breakable: ID tokens from third-party OIDC
providers are checked with RS256
(`crates/zid-methods/src/oauth/oidc/validation.rs:125`). The provider
chooses the algorithm, so this is recorded here and not inventoried further.

## How this was checked

- `cargo tree -i <crate> -e normal` in the zauth workspace for
  `ed25519-dalek`, `curve25519-dalek`, `k256`, `ecdsa`, `elliptic-curve`,
  `ring`, `rustls`, `voprf`, `native-tls`, `openssl-sys` and `aws-lc-rs`.
- A scan of `Cargo.lock` for every elliptic-curve, ring, aws-lc and RSA
  crate, with the packages that depend on each.
- A search of `crates/`, `tests/` and `web/` for curve names, `ed25519_dalek`,
  `k256::`, `opaque_ke::`, `Algorithm::EdDSA` and the JOSE `crv` values.
- For zid: the checkout at `fb62b6e` (the `rev` in the workspace
  `Cargo.toml`), its `Cargo.lock`, `deny.toml` and `src/`.

## zid (fb62b6e, 0.9.0)

`fb62b6e` is both the commit zauth pins and the current head of zid `main`
(checked with `git ls-remote` on cypher-asi/zid). Its parent `3a18b3b` (the
0.9.0 merge) was checked too. The only source change between the two is a
test in `src/keys/neural.rs`: no key type, algorithm or dependency differs,
and neither commit's `Cargo.lock` has an elliptic-curve crate.

- `Cargo.lock` has 72 packages, dev dependencies included. None of them is an
  elliptic-curve, ring, aws-lc or RSA crate. The only public-key crates are
  `ml-dsa =0.1.2` and `ml-kem =0.3.7`.
- `deny.toml` bans by name every elliptic-curve crate (`curve25519-dalek`,
  `ed25519-dalek`, `x25519-dalek`, `k256`, `p256`, `p384`, `ecdsa`,
  `elliptic-curve`, `secp256k1` and others), so one cannot be added unnoticed.
- `src/` has no Ed25519, X25519 or hybrid mode. Ed25519 and X25519 were
  removed in zid 0.4.0.
- In zauth, `derive_identity_signing_keypair`
  (`crates/zid-crypto/src/derivation/identity.rs:9`) returns zid's
  ML-DSA-87 key. Managed identity keys use `IdentitySigningKey::from_seed`
  (`crates/zid-identity-core/src/managed_keys.rs:77`). Machine keys come from
  zid's `derive_machine_keypair`.

## 1. Session access tokens: Ed25519 (EdDSA)

**Where.**

- Key generation: `crates/zid-sessions/src/service/keys.rs:23`
  (`ed25519_dalek::SigningKey::from_bytes` on a seed from
  `derive_jwt_signing_seed`).
- Signing and verifying: `crates/zid-sessions/src/service/tokens.rs:105`,
  `:118`, `:164`. These go through `jsonwebtoken` 9 with
  `Algorithm::EdDSA`, which uses ring underneath. Verification accepts only
  EdDSA.
- Stored key: `JwtSigningKey.public_key: [u8; 32]`
  (`crates/zid-sessions/src/types.rs:46`).
- Published key: the JWKS `OKP` / `Ed25519` key
  (`crates/zid-sessions/src/service/introspection.rs:111`), served at
  `/.well-known/jwks.json` (`crates/zid-server/src/api/sessions.rs:221`).
- Checks: `crates/zid-prove/src/jwt.rs` and
  `crates/zid-prove/src/suites/public.rs:64`.

**Risk.** High. The JWKS publishes the public key, so a quantum attacker
can recover the private key and sign access tokens for any identity, with any
capabilities. Every relying party that checks tokens against the JWKS would
accept them. Recorded tokens give an attacker nothing extra, so this is not a
harvest-now problem: it matters from the day such a machine exists.

**Fix.** Sign access tokens with ML-DSA-87, using the JOSE draft's
`ML-DSA-87` alg and `AKP` key type, with zid's signing key. During the
transition, publish both keys in the JWKS so relying parties can migrate.
`JwtSigningKey.public_key` grows from 32 bytes to 2592, so the stored format
changes. The signature is 4627 bytes, about 6.2 KB in base64url, so tokens
grow by that much. This affects headers and cookies.

## 2. Email/password login (OPAQUE): ristretto255

**Where.**

- Cipher suite: `crates/zid-crypto/src/opaque.rs:17-18`
  (`OprfCs = Ristretto255`, `KeyExchange = TripleDh<Ristretto255, Sha512>`).
- Server: `crates/zid-methods/src/service/email.rs` (login and registration).
- Clients: `crates/zid-client/src/commands/auth.rs`, `crates/zid-bin`, and
  `crates/zid-web/src/opaque.rs`, which runs as WASM in the browser behind
  `web/src/crypto/zid.worker.ts`.
- Dependencies: `opaque-ke` 4 pulls in `voprf` and `curve25519-dalek`.

**Risk.** High, and harvest now. The OPRF hides the password behind a
discrete-log problem in ristretto255. With a recorded login (the blinded
element and the server's evaluation), an attacker who can solve discrete logs
recovers the server's OPRF key. With that key, the password can be guessed
offline at full speed, against that user and against every stored
registration record if the database also leaks. The TripleDH key exchange
that protects the session key is also broken, and so is the server's
long-term AKE key in the server setup.

**Fix.** OPAQUE gets a post-quantum replacement, in two steps, because no
standard post-quantum OPAQUE exists yet:

- Now: wrap the OPAQUE exchange in ML-KEM-1024. The client encapsulates to
  the server's published ML-KEM-1024 key (a zid `MachinePublicKey`-style
  HPKE seal) and sends every OPAQUE message sealed under it, so a recorded
  transcript no longer exposes the OPRF elements. The final session key is
  derived from both the OPAQUE key and the ML-KEM shared secret. This closes
  the harvest-now exposure. An attacker who has a quantum computer during
  the login itself still sees nothing, because they would also have to break
  ML-KEM-1024.
- Later: move to a post-quantum password protocol once one is standardized,
  and drop ristretto255.

TLS on the connection (item 4, and the Vercel edge) protects the transcript
in the meantime only as far as the TLS key exchange itself is post-quantum.

## 3. Wallet sign-in: secp256k1 (EVM) and Ed25519 (Solana)

**Where.**

- EVM: `crates/zid-methods/src/wallet.rs:43` (`verify_eip191_signature`) and
  `:179` (`recover_address`, `k256` ECDSA recovery with keccak256).
- Solana: `crates/zid-methods/src/wallet.rs:83`, through
  `zid_crypto::verify_ed25519_signature`
  (`crates/zid-crypto/src/signatures.rs:137`).
- Schemes: `SignatureScheme::Secp256k1Eip191` and `SignatureScheme::Ed25519`
  (`crates/zid-methods/src/types.rs:315-317`). The stored Solana public key is
  in `crates/zid-methods/src/service/wallet.rs:283`.
- Test-only code: `crates/zid-prove/src/wallet.rs`,
  `crates/zid-methods/src/service/wallet_tests.rs`,
  `tests/integration/wallet_auth.rs` (dev dependency `k256`), and
  `web/e2e/wallet.ts` (dev dependency `@noble/curves`). The shipped web app
  has no elliptic-curve code; wallets sign in the user's own extension.

**Risk.** High for any wallet whose public key is known: every Solana
address (the address is the key), and every EVM address that has ever sent
a transaction or signed a message. An attacker who recovers the private key
can sign the sign-in challenge and take over every zauth account linked to
that wallet. This is not harvest now.

**Decision: accepted, deliberately non-PQ.** The user decided that Solana
and Ethereum wallet sign-in stay as they are for now. zauth cannot change
these curves (the blockchains choose them), and wallet sign-in is an
external sign-in method whose security is the wallet's. It stays in this
inventory so the exposure is on record, but it is not part of the migration
below. Revisit it if either chain adopts post-quantum signatures, or if
quantum risk is judged near. Options at that point include not letting a
wallet be an identity's only credential, or requiring step-up with a
post-quantum credential.

## 4. Outbound TLS key exchange: X25519 / P-256 ECDHE

**Where.**

- `rustls` 0.23 with only the `ring` provider (no `aws-lc-rs` anywhere in
  the tree). It is used by:
  - `reqwest` 0.12 `rustls-tls` in `zid-methods` (OAuth and OIDC),
    `zid-integrations` (webhooks), `zid-server` (Resend email) and
    `zid-prove`;
  - `sqlx` `tls-rustls-ring-webpki` for Postgres (workspace `Cargo.toml:61`).
- `zid-client` uses `reqwest` 0.11 with default features, and `zid-bin`
  uses the workspace `reqwest` with default features. Both use native-tls,
  which is OpenSSL on Linux, so their key exchange depends on the system's
  OpenSSL. The deployed server (`cargo build -p zid-server`) uses rustls
  with ring only.
- Inbound TLS ends at the Vercel edge, outside this repository.

**Risk.** High, and harvest now. The ring provider offers only classical
groups (X25519, P-256, P-384), with no X25519MLKEM768. Recorded Postgres
traffic can be decrypted later, and it carries every stored record: sealed
key material, OPAQUE registration records, sessions and email addresses. The
same applies to OAuth token exchanges and webhook payloads.

**Fix.** This is the cheapest fix on the list:

- Switch rustls to the `aws-lc-rs` provider, which negotiates X25519MLKEM768
  by default. reqwest 0.12's `rustls-tls` feature selects ring. Use
  `rustls-tls-webpki-roots-no-provider` instead, and install the `aws-lc-rs`
  provider as the process default at startup. For sqlx 0.8, use the
  `tls-rustls-aws-lc-rs` feature.
- Move `zid-client` to reqwest 0.12 with rustls.
- Use rustls in `zid-bin` instead of native-tls.

Post-quantum key exchange only takes effect where the server side supports
it too, so check the Postgres host and Vercel's edge.

## 5. Leftovers

These have no effect at runtime, but they mislead readers or keep
elliptic-curve crates in the build.

- `ed25519-dalek` is declared but unused in `crates/zid-bin/Cargo.toml:47`
  and `crates/zid-client/Cargo.toml:11`. Neither crate's `src/` mentions it.
- `DOMAIN_IDENTITY_SIGNING` (`crates/zid-crypto/src/constants.rs:73`) and
  the comments around it (lines 59-72) describe an "Ed25519 identity key".
  Identity keys are ML-DSA-87, and the constant is used only by its own test.
- `zid-crypto`'s `ED25519_PUBLIC_KEY_SIZE` and `ED25519_SIGNATURE_SIZE`
  (`constants.rs:17-21`) and `CryptoError::Ed25519Error` are still in use,
  but only for Solana wallets (item 3).
- `crates/zid-client/README.md` describes Ed25519 and X25519 key pairs.
- `docs/encryption/quantum.md` describes a hybrid ML-DSA-65 / ML-KEM-768
  design that zid no longer has. zid is post-quantum only, with ML-DSA-87 and
  ML-KEM-1024.
- `docs/spec/v0.1.0` and `docs/spec/v0.1.1` describe the old Ed25519 and
  X25519 identity keys. They are versioned specs and are left as history.

**Fix.**

- Remove the two unused dependencies and the stale constant.
- Correct `zid-client/README.md` and `docs/encryption/quantum.md`.
- Add a zauth `deny.toml` that bans elliptic-curve crates, as zid's does. It
  should allow the remaining ones only through the crates that use them
  today (cargo-deny `wrappers`), so new uses fail CI. After the migration,
  that is `k256` and `ed25519-dalek` for wallet sign-in only (`zid-methods`
  and `zid-crypto`'s Solana check, plus the wallet test helpers), and
  `opaque-ke` until the later OPAQUE step.

## Migration phases

Wallet sign-in (item 3) is not in any phase: it is accepted as non-PQ.

1. TLS: switch to the aws-lc-rs provider and move `zid-client` off reqwest
   0.11 (item 4). This closes the harvest-now exposure of stored data.
2. OPAQUE: wrap the exchange in ML-KEM-1024 (item 2). This closes the other
   harvest-now exposure.
3. Access tokens: move to ML-DSA-87, serving both keys during the
   transition (item 1).
4. Leftovers and the ban list (item 5).
5. Later: replace OPAQUE's ristretto255 with a standardized post-quantum
   password protocol (item 2).

## Decisions

- Solana and Ethereum wallet sign-in stay as they are (user decision). They
  are listed as an accepted, deliberately non-PQ external sign-in method and
  are left out of the migration phases. Every other elliptic-curve use that
  zauth controls gets a post-quantum replacement.
- This audit only reports. Each phase is a separate task, because each one
  changes wire formats, dependencies or product behavior.
- `docs/encryption/quantum.md` is left unchanged here and listed as stale
  under item 5. Correcting it is part of that follow-up.
- RSA (OIDC RS256) is noted but not inventoried, because the request covered
  elliptic curves.
- Test-only elliptic-curve code (wallet test helpers, `@noble/curves` in the
  web e2e tests) stays as long as wallet sign-in exists. It needs real
  wallet signatures.
