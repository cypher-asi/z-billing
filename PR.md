## What this changes

aura-gateway now calls z-billing (zpay) with **its own zauth access token** instead of the shared `Z_BILLING_API_KEY`. zpay has stopped accepting shared keys (zpay `docs/configuration.md`, "aura-gateway: calling zpay"), so this has to ship before zpay can let aura-gateway in again.

- **Sign-in.** aura-gateway signs in to zauth as its own service identity:
  1. It calls `GET {ZAUTH_URL}/v1/auth/challenge?machine_id=<ZAUTH_MACHINE_ID>`.
  2. It signs the challenge's canonical 130-byte form with its zid machine key (ML-DSA-87) under the signing context `(Machine, "zauth-machine-challenge")`.
  3. It sends `POST {ZAUTH_URL}/v1/auth/login/machine` with `{challenge_id, machine_id, signature, audience: "z-billing"}`.
  4. It checks that the returned token's `aud` contains `z-billing` before it ever sends it.
- **Calls.** `POST /v1/usage/check` (before each request) and `POST /v1/usage` (after it) carry `Authorization: Bearer <token>`. The request bodies are unchanged. `x-api-key` and `x-service-name` are no longer sent to z-billing.
- **Token cache.** One token is kept in memory. It is renewed about 60 s before `exp`, first through `POST /v1/auth/refresh` and, if that fails, with a new challenge login. A token with 30 s or less left is never sent. Concurrent requests share one sign-in. If zauth is down while the cached token still has more than 30 s left, that token is used.
- **Answers from z-billing:**
  - **401**: drop the token, get a new one, retry once. A second 401 means billing is unavailable.
  - **403**: not retried. It is logged as an error saying zpay's `settings.rs` `AURA_GATEWAY.identity_id` is missing or is not this identity.
  - **503**, or zauth sign-in failing: billing is unavailable.
- **Billing outages keep today's behaviour: fail closed on the pre-check.** As before, any billing failure on the pre-check answers `503 BILLING_UNAVAILABLE` and the request never reaches the provider. A failed debit after the request is logged and not retried, as before.
- **Startup.** The machine key is parsed at startup, so a missing or malformed setting stops the process with the setting's name (never its value). One sign-in is attempted in the background so a zauth problem shows in the logs right away.

### Files

- `crates/domain/proxy/src/zauth.rs` (new) holds:
  - `ZauthConfig` (URL, endpoint paths, audience)
  - the `ChallengeSigner` trait and `ZidMachineSigner`
  - the ported `canonicalize_challenge`
  - `BillingAuth`, the token cache
- `crates/domain/proxy/src/billing.rs`: `post_to_billing` applies the bearer token and the 401/403/503 rules. `check_credits`, `report_usage` and `report_image_usage` take `&BillingAuth` instead of the key.
- `crates/server/src/zauth_settings.rs` (new) reads the `ZAUTH_*` settings. `main.rs` and `state.rs` replace `z_billing_api_key` with `billing_auth`. The handlers pass it through.
- New dependency: `zid` from `github.com/cypher-asi/zid` (public), at the same rev zauth pins (`fb62b6e`), so the signatures are exactly what zauth verifies. `Cargo.lock` moves `zeroize` to 1.9.2 and `getrandom` 0.4 to 0.4.4 for it. zid needs Rust 1.88 or newer.
- `README.md`, `docs/api.md`, `.env.example`: the new settings and the behaviour above.

## Deployment

Do these at the same time as deploying this change.

**Add** (Render environment of aura-gateway):

| Variable | Value |
|---|---|
| `ZAUTH_URL` | `https://zauth.zero.tech` |
| `ZAUTH_IDENTITY_ID` | aura-gateway's zauth identity UUID, the same value zpay puts in `AURA_GATEWAY.identity_id` |
| `ZAUTH_MACHINE_ID` | UUID of the machine enrolled on that identity |
| `ZAUTH_MACHINE_KEY` | **Secret.** The 32-byte zid key seed that machine key is derived from, as 64 hex digits |

These are optional and only needed if zauth differs from the defaults: `ZAUTH_MACHINE_KEY_EPOCH` (default `0`), `ZAUTH_AUDIENCE` (default `z-billing`), `ZAUTH_CHALLENGE_PATH` (`/v1/auth/challenge`), `ZAUTH_LOGIN_PATH` (`/v1/auth/login/machine`) and `ZAUTH_REFRESH_PATH` (`/v1/auth/refresh`).

**Remove:** `Z_BILLING_API_KEY`.

**Keep:** `Z_BILLING_URL`.

Order: zauth issues `z-billing` tokens to aura-gateway's machine identity first. zpay then lists that identity in `AURA_GATEWAY.identity_id`. Then this change deploys. Until zpay lists the identity, z-billing answers 403 and the pre-check fails closed, which is no worse than today's 401.

## Not changed

- The Anthropic provider request still sends `x-api-key: <ANTHROPIC_API_KEY>` in `crates/domain/proxy/src/providers.rs`. That is how Anthropic's Messages API authenticates the platform key. It is unrelated to z-billing and must stay.

## Tests

- `crates/domain/proxy/src/zauth/tests.rs` (22 tests). They run against a mock zauth and a mock z-billing:
  - `check_sends_the_zauth_token_as_bearer_and_the_body_unchanged`: the token header is sent, nothing else authenticates, and the body is unchanged.
  - `usage_report_sends_the_zauth_token_as_bearer`
  - Cache and refresh:
    - `the_token_is_cached_across_calls`
    - `concurrent_callers_share_one_sign_in`
    - `a_token_near_expiry_is_refreshed_before_use`
    - `a_failed_refresh_falls_back_to_a_new_login`
    - `the_cached_token_is_used_while_zauth_is_down_if_it_has_time_left`
    - `a_token_with_30_seconds_or_less_is_never_used`
  - 401:
    - `a_401_gets_a_new_token_and_retries_once`
    - `a_second_401_is_billing_unavailable_without_a_third_try`
    - `a_401_on_the_usage_report_is_retried_once_too`
    - `invalidate_leaves_a_token_another_caller_already_replaced`
  - 403: `a_403_is_not_retried_and_keeps_the_token`
  - 503: `a_503_is_billing_unavailable_and_keeps_the_token`
  - zauth failures:
    - `zauth_refusing_the_login_is_billing_unavailable`
    - `zauth_unreachable_is_billing_unavailable`
    - `a_token_for_another_audience_is_refused_before_it_is_sent`
  - `audience_and_paths_are_configurable`
  - Signing:
    - `canonical_challenge_matches_zauth_byte_for_byte`: a vector printed by zauth's own `zid-crypto`.
    - `zid_signature_verifies_under_zauths_machine_challenge_context`
    - `zid_signer_refuses_a_challenge_for_another_machine`
    - `a_seed_that_is_not_32_hex_bytes_is_refused`
- `crates/server/src/zauth_settings.rs` (3 tests): complete settings, each missing setting named, and a bad key refused without being echoed.
- The existing proxy handler tests run unchanged against the mock billing.

Run locally:

- `cargo build --workspace --all-targets`: passes.
- `cargo test --workspace`: 137 (proxy) and 42 (server) pass.
- `cargo clippy --workspace --all-targets`: no new findings. `main` already fails `-D warnings` with today's clippy, in code this PR doesn't touch, and this PR adds nothing to that list.
- `cargo fmt --all -- --check`: the new files are formatted. `main` already has fmt diffs in `google_compat.rs`, `storage.rs`, `generate_3d.rs`, `generate_video.rs`, `router.rs` and `auth/src/lib.rs`, and this PR adds none.
