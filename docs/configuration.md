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
| `ZERO_SIGN_IN_*` | `zero_sign_in_redirect` | Off | zauth does not serve `/oauth/authorize` yet. The agreed values are ready in `ZAUTH_REDIRECT_SIGN_IN` (`https://zauth.zero.tech/oauth/authorize`, `zpay-operator`, `https://zpay.zero.tech/operator/api/sign-in/callback`); switch it on when zauth ships the flow. |
| `FRONTEND_URL` | `frontend_url` | `https://zpay.zero.tech` | zpay's public URL; zpay serves the Checkout return pages `/checkout/success` and `/checkout/cancelled` and the Customer Portal return page `/portal/returned` itself. |
| `CORS_ORIGINS` | `cors_origins` | `[]`: no cross-origin access | The operator console is same-origin. Production answered no origin before this change either (preflights from zero.tech, zos, aura and wilderworld origins got no `Access-Control-Allow-Origin`). |
| `STRIPE_PRICE_PRO` | `stripe_prices.pro` | **PLACEHOLDER** `None` | A live price id charges money; only the user can give it. |
| `STRIPE_PRICE_PRO_LEGACY`, `STRIPE_PRICE_CRUSADER`, `STRIPE_PRICE_SAGE` | `stripe_prices.*` | **PLACEHOLDER** `None` | As above, if those plans are still billed. |
| `STRIPE_TEST_PRICE_PRO` | `stripe_test_price_pro` | **PLACEHOLDER** `None` | The Pro price of the separate Stripe test account. |
| `BILLING_CHECK_ENABLED` + `BILLING_CHECK_ORIGIN` | `billing_check_origin` | `None`: page not mounted | Production returned 404 for `/operator/billing-check` before this change. Set an `https` origin to mount it. |
| `ZOS_API_URL` | `zos_api_url` | `https://zosapi.zero.tech` | The zOS API used across the org (aura-os and zos hard-code it). Calls are made only when the secret `ZOS_API_INTERNAL_TOKEN` is set. |
| `LISTEN_ADDR` | `listen_addr` | `0.0.0.0:8080` | The previous default; the Vercel function binds Vercel's port instead. |
| `MAX_BODY_BYTES` | `max_body_bytes` | 1 MiB | The previous default. |
| `REQUEST_TIMEOUT_SECONDS` | `request_timeout_seconds` | 30 | The previous default. |

### What a placeholder does

- **No operators:** every operator console and catalog write route answers 403.
- **No live plan prices:** `POST /v1/subscriptions/checkout` and the console's
  `live-pro-subscription` refuse with an error naming `STRIPE_PRICE_PRO`, and
  the readiness check says `Not ready: STRIPE_PRICE_PRO`. Subscription webhooks
  (`customer.subscription.*`, `invoice.paid`) **change no plan and grant no
  allowance** while no plan price is configured: every price would otherwise
  read as Mortal and downgrade paying subscribers. They log
  `No STRIPE_PRICE_* setting is configured` instead.
- **No test price:** the test-mode billing check cannot start Checkout.

To fill one in, edit `PRODUCTION` in `settings.rs`, run
`cargo test -p z-billing-service --lib settings` and ship it.

## Secret environment variables

These are the only variables the service reads. Set them in Vercel
(Production) or, locally, in your shell.

| Variable | Needed | Purpose |
|---|---|---|
| `DATABASE_URL` | Yes: the service refuses to start without it | PostgreSQL connection string |
| `ZPAY_API_KEY` | Yes, for service callers | Shared secret callers such as aura-router send in `X-API-Key`. The deprecated `SERVICE_API_KEY` is read when it is unset or empty |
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

- **Compile-time profile, not a runtime switch.** `local-dev` is a Cargo
  feature, so production cannot be pointed at other settings by an
  environment variable. Tests build `ServiceConfig` directly.
- **Placeholders keep features off.** Unknown values that grant access or
  charge money are empty, never guessed.
- **Unconfigured prices never downgrade.** Without any plan price, subscription
  webhooks leave accounts as they are rather than mapping every price to
  Mortal.
- **Setting names are kept.** Messages and the catalog's `stripe_price_env`
  links keep naming `STRIPE_PRICE_PRO` and friends; they now name settings.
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
