# Configuration: settings in code, secrets in the environment

zpay keeps its non-secret settings as constants in
[`crates/z-billing-service/src/settings.rs`](../crates/z-billing-service/src/settings.rs).
Only secrets are environment variables. Changing a setting is a code change:
it is reviewed, tested (`settings::tests` checks every constant the way the
service does at startup) and deployed with the next green commit on `main`.

## Which values a build uses

| Where | Settings | How |
|---|---|---|
| Production (zpay.zero.tech, every Vercel deployment) | `settings::PRODUCTION` | The default. Nothing to set. |
| A developer machine | `settings::LOCAL` | `cargo run -p z-billing-service --features local-dev` |
| Tests | Whatever the test needs | Build `ServiceConfig { .. }` directly, usually with `..Default::default()` |

The choice is made at compile time with the `local-dev` Cargo feature, so no
environment variable can switch production to other settings. The deploy
build (`scripts/build-vercel-prebuilt.sh`) never enables the feature, and a
release build with it does not compile. `LOCAL`
is `PRODUCTION` with checkout returning to `http://localhost:8080`, listening
on `127.0.0.1:8080` and no zOS sync.

## Production settings

The names are the former environment variables. Logs, error messages and the
operator console's readiness check still use them.

| Setting | Field in `settings.rs` | Production value | Source |
|---|---|---|---|
| `AUTH_BASE_URL` | `auth_base_url` | `https://zauth.zero.tech` | zauth serves its API on the sign-in origin (`vercel.json` routes everything to `zid-server`); `GET https://zauth.zero.tech/.well-known/jwks.json` answers with zauth's Ed25519 key. |
| `AUTH_ISSUER` | `auth_issuer` | `None` (= `AUTH_BASE_URL`) | zauth's production `JWT_ISSUER` is not in any repo; see "Still unknown". |
| `AUTH_AUDIENCE` | `auth_audience` | `z-billing` | zpay's token audience (docs/operator-identity.md). |
| `OPERATOR_IDENTITY_IDS` | `operator_identity_ids` | **PLACEHOLDER** `[]`: nobody is an operator | Only the user knows who operates billing. |
| Service callers (replaces the `ZPAY_API_KEY` secret) | `service_callers` | `[AURA_GATEWAY]`, with `AURA_GATEWAY.identity_id` **PLACEHOLDER** `None`: no service gets in | aura-gateway is the only service that calls zpay; its zauth identity does not exist yet (see [aura-gateway: calling zpay](#aura-gateway-calling-zpay)). |
| `ZERO_SIGN_IN_*` | `zero_sign_in_redirect` | Off | zauth does not serve `/oauth/authorize` yet. The agreed values are ready in `ZAUTH_REDIRECT_SIGN_IN` (`https://zauth.zero.tech/oauth/authorize`, `zpay-operator`, `https://zpay.zero.tech/operator/api/sign-in/callback`); switch it on when zauth ships the flow. |
| `FRONTEND_URL` | `frontend_url` | `https://zpay.zero.tech` | zpay's public URL; zpay serves the Checkout return pages `/checkout/success` and `/checkout/cancelled` and the Customer Portal return page `/portal/returned` itself. |
| `CORS_ORIGINS` | `cors_origins` | `[]`: no cross-origin access | The operator console is same-origin. Production answered no origin before this change either (preflights from zero.tech, zos, aura and wilderworld origins got no `Access-Control-Allow-Origin`). |
| Plan products and prices (formerly `STRIPE_PRICE_PRO`, `STRIPE_PRICE_PRO_LEGACY`, `STRIPE_PRICE_CRUSADER`, `STRIPE_PRICE_SAGE`, `STRIPE_TEST_PRICE_PRO`) | `stripe_plans` (`STRIPE_PLANS`) | Plan keys and names only, no Stripe ids | Looked up in Stripe; see [Stripe plans](#stripe-plans). |
| `BILLING_CHECK_ENABLED` + `BILLING_CHECK_ORIGIN` | `billing_check_origin` | `None`: page not mounted | Production returned 404 for `/operator/billing-check` before this change. Set an `https` origin to mount it. |
| `ZOS_API_URL` | `zos_api_url` | `https://zosapi.zero.tech` | The zOS API used across the org (zos hard-codes it). Calls are made only when the secret `ZOS_API_INTERNAL_TOKEN` is set. |
| `LISTEN_ADDR` | `listen_addr` | `0.0.0.0:8080` | The previous default; the Vercel function binds Vercel's port instead. |
| `MAX_BODY_BYTES` | `max_body_bytes` | 1 MiB | The previous default. |
| `REQUEST_TIMEOUT_SECONDS` | `request_timeout_seconds` | 30 | The previous default. |

### What a placeholder does

- **No operators:** every operator console and catalog write route answers 403.
- **No service caller identity:** every service endpoint (`/v1/usage/*`,
  `/v1/credits/*-grant`) answers 403 to a valid zauth token and 401 to
  anything else. Before this change they answered 401 in production too,
  because `ZPAY_API_KEY` was never set.

To fill one in, edit `PRODUCTION` in `settings.rs`, run
`cargo test -p z-billing-service --lib settings` and ship it.

## Stripe plans

Code keeps no Stripe ids: no price ids and no product ids. `STRIPE_PLANS` in
`settings.rs` lists each plan's key and name, and the service finds the
plan's product in Stripe itself. It uses the key it already has:
`STRIPE_API_KEY` for live, and `STRIPE_TEST_API_KEY` for the separate test
account.

**What the user gives:** on each plan's product in the Stripe dashboard, the
metadata `zpay_plan` with the value below. Nothing is copied into code or
Vercel.

| Plan | `zpay_plan` value | Name matched when untagged | Price (the product's default price) | Checkout | Live status |
|---|---|---|---|---|---|
| Pro | `pro` | `Pro` | USD 20.00 a month | Yes | Tagged by the user |
| Crusader | `crusader` | `Crusader` | USD 60.00 a month | Yes | Tagged by the user |
| Sage | `sage` | `Z Sage` | USD 200.00 a month | Yes | Tagged by the user (Z Sage) |
| OG Pro | `og_pro` | `OG Pro` | an earlier Pro price | No: it only maps existing subscriptions to Pro | Untagged; optional |

### How a plan is found

1. zpay lists the account's active products
   (`GET /v1/products?active=true`, default prices expanded).
2. A plan's product is the one whose metadata `zpay_plan` equals the plan's
   value. Values are compared exactly after trimming spaces, so `Pro` is not
   `pro`. A product with a value that names no plan is logged and ignored.
3. If no product has that metadata, the plan's product is the untagged
   product whose name equals the plan's name, ignoring case. Tagged products
   never match by name.
4. If two or more products match, or none does, the plan is **not resolved**.
   zpay logs the reason and never guesses.
5. The plan's price is the product's **active default price**. Making a new
   price the default in the Stripe dashboard changes what checkout sells, with
   no code change.

The result is cached for each account and refreshed when a request needs it
and the copy is more than 5 minutes old. A failed lookup is retried after 30
seconds, and the last good mapping is kept in the meantime. Each lookup gives
up after 10 seconds. Nothing is looked up at startup.

### Seeing the mapping zpay resolved

- **Log:** every lookup writes one info line,
  `Stripe plan products resolved`, with `stripe_account` (`live` or `test`)
  and a `mapping` field such as
  `pro -> prod_... "Pro" (by metadata), price price_...; crusader -> ...; sage -> prod_... "Z Sage" (by metadata), price price_...; og_pro -> no product (optional; maps existing subscriptions only)`.
  A plan checkout cannot sell is also logged as an error,
  `Plan checkout is off: <reason>`. A missing `og_pro` is only a debug
  line.
- **Operator console:** the `live-readiness` read ("Check live billing
  settings") shows the same mapping under `Live plan products`, and lists
  `Pro price (live product zpay_plan=pro)` under "Not ready" when Pro cannot
  be sold.

### When a plan is not resolved

- **Checkout:** `POST /v1/subscriptions/checkout` and the zOS Pro route
  answer 503 `service_unavailable`, naming the plan and why (no product,
  several products, or no active default price). The console's
  `live-pro-subscription` answers 503 `price_unavailable`, and the test-mode
  billing check shows "Checkout unavailable". Only that plan is affected.
- **Stripe unreachable:** the same checkouts answer 503 (the public message
  doesn't repeat Stripe's error text, but the log does). Subscription webhooks
  (`customer.subscription.created`/`updated`, subscription `invoice.paid`)
  answer 503 **before** the event is recorded, so Stripe delivers them again
  later. Every other route and event works as usual.
- **No plan resolved at all** (no product tagged or named for any plan):
  subscription webhooks **change no plan and grant no allowance**, because
  every price would otherwise read as Mortal and downgrade paying
  subscribers. They log
  `No zpay plan has a Stripe product; subscription update left unapplied`.

### Mapping webhooks to plans

A subscription item or invoice line maps to a plan by its **product**
(`price.product`, or `pricing.price_details.product` on newer API versions).
Every price of a plan's product, including older prices that existing
subscribers still pay, maps to that plan. An event that names no product is
matched by price id against the plans' current default prices. A product
that belongs to no plan reads as Mortal, as an unknown price did before.
If subscribers still pay for Pro on a product that isn't tagged `pro`, tag
that product `og_pro` (or name it `OG Pro`). Otherwise their next
subscription update reads as Mortal.

## Secret environment variables

These are the only variables the service reads. Set them in Vercel
(Production) or, locally, in your shell.

| Variable | Needed | Purpose |
|---|---|---|
| `DATABASE_URL` | Yes: the service refuses to start without it | PostgreSQL connection string |
| `STRIPE_API_KEY` | For payments | Live Stripe secret key (or `.secrets/stripe.json`) |
| `STRIPE_WEBHOOK_SECRET` | For payments | Signing secret of `POST /webhooks/stripe` |
| `STRIPE_TEST_API_KEY`, `STRIPE_TEST_WEBHOOK_SECRET` | No | The separate Stripe test account (docs/operator-stripe-modes.md) |
| `PAYMENTS_INTERNAL_TOKEN` | For the payments internal API | Falls back to `INTERNAL_SERVICE_TOKEN` |
| `ZOS_API_INTERNAL_TOKEN` | For zOS Pro sync | Falls back to `INTERNAL_SERVICE_TOKEN` |
| `ADMIN_API_KEY` | No | Admin credit operations |
| `AUTH_COOKIE_SECRET` | No | zOS HS256 tokens on the routes that accept them; never operator sessions |
| `MIXPANEL_PROJECT_TOKEN` | No | Server-side analytics |
| `ANTHROPIC_ADMIN_API_KEY` | No | Daily provider cost sync |
| `LAGO_API_KEY`, `LAGO_WEBHOOK_SECRET` | No | Lago credentials (or `.secrets/lago.json`); `LAGO_API_URL` and `LAGO_ORGANIZATION_ID` travel with them because they name the self-hosted Lago those credentials belong to |
| `WILDER_PACKS_FULFILLMENT_WEBHOOK_SECRET` | For Wilder fulfilment | Signs fulfilment webhooks |

Platform variables (`RUST_LOG`, `VERCEL_*`) are not zpay settings.

No variable lets a service in. `ZPAY_API_KEY` and `SERVICE_API_KEY` are no
longer read, and an `X-API-Key` header grants nothing; services use zauth
tokens (next section). Remove both variables from the Vercel project.

## aura-gateway: calling zpay

aura-gateway ([cypher-asi/aura-gateway](https://github.com/cypher-asi/aura-gateway))
is the only service that calls zpay. It authenticates with a **zauth access
token**, never a shared secret. This section is the contract for its side.

### What aura-gateway sends

| | |
|---|---|
| Header | `Authorization: Bearer <zauth access token>`, exactly one. No `X-API-Key`, no `X-Service-Name` (both are ignored), no cookie. |
| Issuer | `https://zauth.zero.tech` (zpay's `AUTH_BASE_URL` / `AUTH_ISSUER`) |
| Audience | `z-billing`: the token's `aud` must contain it and must not contain `zero-vault` |
| Subject | aura-gateway's own zauth identity UUID, the value in `AURA_GATEWAY.identity_id` |
| Lifetime | At most 900 seconds (`exp - iat`), on an active zauth session |

zpay checks it like an operator console token
([operator-sign-in.md](operator-sign-in.md), `zero_sign_in.rs`): EdDSA
signature against zauth's `/.well-known/jwks.json`, issuer, audience, time
window, every zauth claim present, then `POST /v1/auth/introspect` to confirm
the session is not revoked. Only then does it compare `sub` with the allowed
service callers in `settings.rs`.

**Introspection is cached for service callers.** zauth rate-limits each
client IP to 100 requests a minute on every route, introspection included, so
introspecting each billing call would turn busy traffic into zauth 429s and
zpay 503s. For a token whose `sub` is an allowed service caller, zpay
remembers zauth's positive answer for at most 60 seconds and never past the
token's `exp` (`introspection_cache.rs`). Every other check (signature,
issuer, audience, time window) still runs on every call, so an expired token
is refused at once. A negative answer (inactive, another identity, 401/403)
and any error (429, 5xx, timeout) are never cached: the next call asks zauth
again. Operator console tokens and other identities are introspected on every
call, as before. The cache is in memory, per instance, bounded at 1024
tokens; on Vercel each instance starts empty, which only costs one
introspection. Revoking aura-gateway in zauth therefore takes up to 60
seconds to reach zpay (see [Decisions](#decisions)).

### Endpoints

| Endpoint | Used by aura-gateway for |
|---|---|
| `POST /v1/usage/check` | The credit pre-check before each provider request (synchronous) |
| `POST /v1/usage` | Debiting the actual cost after the request (background) |
| `POST /v1/usage/batch`, `POST /v1/usage/quote` | Available; same auth |
| `POST /v1/credits/signup-grant`, `/daily-grant`, `/referral-grant` | Available; same auth |

Request and response bodies are unchanged. The usage source recorded for
its events is `aura-gateway`, and its `metadata.cost_observability` is
trusted for analytics because the name now comes from its verified identity,
not from a header.

| zpay answers | Meaning | aura-gateway should |
|---|---|---|
| `401` | No token, or a token that is malformed, forged, expired, for another audience or issuer, or on a revoked session | Get a new token once and retry once; then treat billing as unavailable |
| `403` | A valid zauth token whose identity is not an allowed service caller | Not retry: the identity in zpay's `settings.rs` is missing or different |
| `503` | zpay could not reach zauth to check the token | Treat billing as unavailable (`BILLING_UNAVAILABLE`) |

### Getting a token

Keep one token in memory, renew it about 60 seconds before its `exp`, and
never send one with less than 30 seconds left. The credential aura-gateway
holds is its own signing key for zauth, not anything zpay knows.

**How aura-gateway gets a token (zauth service clients).** zauth's change is
on branch `aura/zauth-service-tokens-handoff-eng202` of this repo: the zauth
commit on top of zauth's OAuth/PKCE commit, plus a `PR.md` commit that stays
out of zauth. The branch never goes to zpay `main`. zauth's own description
is its `docs/integration/service-clients.md`.

1. aura-gateway's zauth identity is a **service client**: an entry in zauth's
   `SERVICE_CLIENTS` setting,
   `[{"client_id":"aura-gateway","identity_id":"<uuid>","audience":"z-billing"}]`.
   A registered identity only ever gets `z-billing` tokens. zauth refuses it
   any person sign-in (email, OAuth, wallet, or machine sign-in without the
   audience) with 403.
2. It signs in with its zid machine key (ML-DSA-87, zid 0.9, epoch 0; not
   Ed25519):
   - It calls `GET /v1/auth/challenge?machine_id=<uuid>`.
   - It signs the challenge's canonical form under the signing context
     `(Machine, "zauth-machine-challenge")`.
   - It sends `POST /v1/auth/login/machine` with
     `{"challenge_id", "machine_id", "signature", "audience": "z-billing"}`
     (hex signature).
   - The answer is `{access_token, refresh_token, session_id, machine_id, expires_at}`.
3. The access token has:
   - `aud: ["z-billing"]` only, `capabilities: []`
   - `sub` = the service identity
   - zauth's full claim set, with `iat` = `nbf`
   - a lifetime of `min(ACCESS_TOKEN_EXPIRY_SECONDS, 900)`
   - zauth's normal issuer and signing keys
4. `POST /v1/auth/refresh` `{refresh_token, session_id, machine_id}` renews it.
   The new token keeps `z-billing`, and the refresh token rotates, with
   reuse detection. On any refresh error aura-gateway signs in again.
5. `POST /v1/auth/introspect` accepts these tokens and answers
   `{"active": true, "identity_id": "<sub>"}` while the session is live and
   the entry is registered. Every other zauth route refuses them. zauth does
   not count registered services against its per-identity request limit
   (1000/hour) on introspection, because zpay introspects on every call.
6. Revocation: any of the following makes the token inactive at zpay's next
   introspection (within 60 seconds, because zpay caches positive answers;
   see above), and refresh and sign-in are refused:
   - setting `"disabled": true` on the entry (the service stays unable to
     sign in as a person)
   - removing the entry
   - revoking the session or machine key
   - freezing the identity

**Creating aura-gateway's identity (operator, from a zauth checkout):**

```sh
cargo run -p zid-client -- --server https://zauth.zero.tech \
  create-service-identity --name aura-gateway --audience z-billing \
  --out aura-gateway.credential
```

The command does three things:

- It creates the identity with one machine key. The identity's Neural Key
  is used once and dropped, so rotation means a new identity.
- It prints the identity's UUID and the `SERVICE_CLIENTS` entry.
- It writes a 0600 env file with `ZAUTH_IDENTITY_ID`, `ZAUTH_MACHINE_ID` and
  the secret `ZAUTH_MACHINE_KEY`: the 32-byte machine key seed as 64 hex
  digits, which are exactly aura-gateway's settings.

To check a deployment, with those settings in the environment, run
`cargo run -p zid-client -- --server https://zauth.zero.tech service-token --audience z-billing`.
It prints a token.

### Turning it on

1. zauth merges the service client change, then the operator creates
   aura-gateway's identity as above, adds its entry to zauth's
   `SERVICE_CLIENTS` and redeploys zauth. zauth's `JWT_ISSUER` must equal
   zpay's `AUTH_ISSUER` (zauth defaults to `https://zid.zero.tech`, zpay to
   `AUTH_BASE_URL`).
2. Put that identity UUID in `AURA_GATEWAY.identity_id` in
   `crates/z-billing-service/src/settings.rs`, run
   `cargo test -p z-billing-service --lib settings` and ship.
3. aura-gateway replaces `Z_BILLING_API_KEY` and its `x-api-key` header with
   the bearer token above, and deploys. The change is built: branch
   `aura/aura-gateway-zauth-handoff-eng201` of this repo holds it on top of
   aura-gateway's `main`, with a `PR.md` commit on top that stays out of
   aura-gateway (and the branch never goes to zpay `main`). Its settings are
   `ZAUTH_URL`, `ZAUTH_IDENTITY_ID`, `ZAUTH_MACHINE_ID` and the secret
   `ZAUTH_MACHINE_KEY`; it asks for `audience: "z-billing"` in the login
   request and refuses a token whose `aud` lacks it. It fails closed: while
   billing is unavailable (403, 503, a second 401, zauth down) the pre-check
   answers `503 BILLING_UNAVAILABLE`, as it did for outages before.

Until step 2 every service endpoint refuses aura-gateway with 403, which is
no worse than today's 401.

## Not moved yet

The zOS and Wilder compatibility routes (docs/payments-compatibility.md) still
read these non-secret variables. Their production values are unknown and
they drive live payments, so moving them blind could switch a payment flow off
or change what customers are charged or granted:

`STRIPE_ZERO_PRO_PRICE_ID`, `STRIPE_CREDIT_TIER_<TIER>_PRICE_ID`,
`CREDITS_PER_USD_CENT`, `CREDITS_CHECKOUT_SUCCESS_URL`,
`CREDITS_CHECKOUT_CANCEL_URL`, `WILDER_PACKS_SCHEDULER_ENABLED`,
`WILDER_PACKS_WILD_EXECUTE_WEBHOOK_URL`, `WILDER_PACKS_FULFILLMENT_WEBHOOK_URL`,
`WILDER_PACKS_DAILY_RESET_HOUR_UTC`, `WILDER_PACKS_AUTOBUY_DELAY_MINUTES`,
`AUTH_AUTH0_DOMAIN`, `AUTH_AUTH0_AUDIENCE`, `SIGNUP_GRANT_CREDITS`,
`REFERRAL_GRANT_CREDITS`, `DAILY_GRANT_MORTAL`, `DAILY_GRANT_PRO`,
`DAILY_GRANT_CRUSADER`, `DAILY_GRANT_SAGE`.

`SANDBOX_BROWSER_FIXTURE_PATH` is a hook for the local browser suite only.

## Decisions

- **zauth is the only way a service gets in; no backdoor between services.**
  zpay used to let in any request whose `X-API-Key` matched `ZPAY_API_KEY`
  (or `SERVICE_API_KEY`). A shared secret like that is a second, weaker door
  next to zauth: it never expires, cannot be revoked per caller, names no
  caller (anyone could send any `X-Service-Name`), and leaks with every copy
  of the deployment's environment. It is removed. A service now proves who it
  is to zauth with its own key and presents a short-lived, revocable zauth
  token for zpay's audience, checked like an operator's. The allowed
  service identities are code in `settings.rs`, reviewed like any change;
  nothing in the environment or the request can add one.
- **Same audience as the operator console, separate allowlists.** Service
  tokens use zpay's audience `z-billing`. An operator identity is not a
  service caller and a service identity is not an operator unless it is
  listed in both, which nobody should do.
- **Service-caller introspection is cached for up to 60 seconds.** zauth
  limits each client IP to 100 requests a minute on all routes, introspection
  included, and aura-gateway fails closed on zpay's 503, so introspecting
  every billing call would block aura-gateway's users under heavy traffic.
  zpay caches zauth's positive introspection answer for service-caller tokens
  only, for at most 60 seconds and never past the token's `exp`. Negative
  answers and errors are never cached. The cost: revoking a token or
  disabling aura-gateway in zauth takes up to 60 seconds to reach zpay (per
  Vercel instance, each with its own cache). Operator console tokens are
  still introspected on every request: they are few, and an operator's
  revocation takes effect at once. The cache is per instance, in memory,
  bounded at 1024 tokens; nothing is shared between instances or persisted.
- **aura-router, aura-os and aura-swarm are deprecated.** aura-gateway is the
  only caller; the allowlist holds only `AURA_GATEWAY`.
- **Compile-time profile, not a runtime switch.** `local-dev` is a Cargo
  feature, so production cannot be pointed at other settings by an
  environment variable. Tests build `ServiceConfig` directly.
- **Placeholders keep features off.** Unknown values that grant access are
  empty, never guessed.
- **Stripe plans are found in Stripe, not copied into code.** Code keeps a
  key and a name per plan (`STRIPE_PLANS`). The service lists the account's
  active products and takes the one whose metadata `zpay_plan` equals the
  key: `pro`, `crusader`, `sage`, `og_pro`. The values are lowercase and
  compared exactly after trimming spaces. Only when no product carries the
  metadata does it fall back to the product name, ignoring case. It then uses
  that product's active default price. Two matches or none refuse that plan's
  checkout and are logged; zpay doesn't guess. This replaced hand-copied
  `price_...` ids (and briefly planned product ids): the user only tags
  products in the dashboard.
- **The plans on sale are Pro, Crusader and Sage.** The user tagged the live
  products `pro` (USD 20 a month), `crusader` (USD 60) and `sage` (Z Sage, USD
  200). `og_pro` is not sold. It is kept, untagged, only so that
  subscriptions on an earlier Pro product (tagged `og_pro` or named
  `OG Pro`) keep mapping to Pro. When it is missing, nothing is blocked
  and only a debug line is logged.
- **The earlier Pro plan is OG Pro (`og_pro`).** At the user's request its
  `zpay_plan` value was renamed from `legacy_pro` to `og_pro`, and its
  fallback product name from `Legacy Pro` to `OG Pro`, so the value and the
  name read the same in logs and in the console's live-settings check. No
  live product was tagged or named for this plan, so the rename unmaps no
  subscriber. An earlier Pro product must now be tagged `og_pro` (or named
  `OG Pro`); `legacy_pro` is reported as an unrecognized value.
- **Refresh on demand, not on a timer.** The mapping is refreshed by the first
  request that needs it once it is 5 minutes old. zpay runs as a Vercel
  function, where a background timer doesn't run between requests, and this
  way startup and tests never wait on Stripe. A new default price is picked up
  within 5 minutes.
- **Webhooks map by product.** Every price of a plan's product, old or new,
  maps to that plan. When Stripe can't be asked, plan webhooks answer 503
  before the event is claimed, so Stripe retries instead of the event being
  lost or misread.
- **No resolved plan never downgrades.** With no plan product found at all,
  subscription webhooks leave accounts as they are rather than mapping every
  price to Mortal.
- **The console's Pro action still requires USD 20.00.** `live-pro-subscription`
  promises "USD 20.00 monthly" on screen, so it still checks the looked-up
  price at Stripe and refuses any other amount. Changing Pro's price in Stripe
  changes `POST /v1/subscriptions/checkout` right away, but the console's Pro
  action needs a code change to its wording and check.
- **Catalog link names are kept.** The billing catalog's `stripe_price_env`
  link keeps the key `STRIPE_PRICE_PRO` as a stable name; no setting holds a
  price any more.
- **Compatibility settings wait for their values** (above).
- **The Customer Portal returns to `/portal/returned`.** It used to return to
  `FRONTEND_URL` + `/settings`, which zpay does not serve, so people leaving
  the portal on zpay.zero.tech saw a 404. No other zpay page fits: the
  operator console needs a sign-in and the billing check is not mounted in
  production. The new page matches the Checkout return pages: static, no
  links, neutral copy (it does not claim anything changed, since a redirect is
  no evidence) and "you can close this tab". Both portal routes,
  `POST /v1/subscriptions/portal` and the console's `live-billing-portal`,
  build the address with `checkout_pages::portal_return_url`, and
  `tests/portal_return.rs` requests the sent `return_url` from the router.
