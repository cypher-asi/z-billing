# Live operator console

The operator console at `https://zpay.zero.tech/operator` works against
production. An authorized operator gets past the locked page, sees the live
workflow catalog, and can start real (live-mode) Stripe payments for **their
own** billing account. Each payment is confirmed on a Stripe-hosted page and
settled by the signed `/webhooks/stripe` delivery, like every other zpay
payment.

**Real money moves.** Every live action creates live Stripe objects and writes
production billing data. The console says `Mode: LIVE` at the top, and every
API answer carries `x-zpay-stripe-mode: live`.

## Who may use it

There is one rule, the same as `GET /operator/api/session`
([operator-identity.md](operator-identity.md)): a verified, active zero sign
in session whose identity is listed in `OPERATOR_IDENTITY_IDS`. Every console
route takes the `Operator` check (`src/operator_access.rs`) before it reads
anything:

| Status | Body `error` | Meaning |
|---|---|---|
| 401 | `not_signed_in` | No token, or a bad, expired or revoked one |
| 403 | `not_an_operator` | Signed in, but not in `OPERATOR_IDENTITY_IDS` |
| 503 | `sign_in_unavailable` | zero sign in could not be checked |

This covers `GET /operator/api/workflows`, `POST /operator/api/actions/:id`,
`POST /operator/api/session` and the Stripe test-mode page
`/operator/billing-check` (see [operator-stripe-modes.md](operator-stripe-modes.md)).
Nothing the browser sends (claims, headers, body fields) grants access or
picks an account, amount or price.

## API

| Route | What it does |
|---|---|
| `GET /operator/api/session` | Is the caller an operator? `{"mode":"live",...}` |
| `POST /operator/api/session` | Exchanges `Authorization: Bearer <token>` for the console cookie (below) |
| `DELETE /operator/api/session` | Clears the console cookie (sign out) |
| `GET /operator/api/sign-in` | `{"redirect":true\|false}`: is the redirect sign-in configured? No session needed |
| `GET /operator/api/sign-in/start` | Starts the redirect sign-in (PKCE): `303` to zauth, or to `/operator?sign_in=unavailable` |
| `GET /operator/api/sign-in/callback` | zauth returns here; on success sets the console cookie, `303 /operator`; otherwise `303 /operator?sign_in=<reason>` |
| `GET /operator/api/workflows` | The live catalog: `[{id,title,category,kind,description,evidence,routes}]` |
| `POST /operator/api/actions/:id` | Runs one workflow. Body exactly `{"confirm":false}` (read) or `{"confirm":true}` (write), `Content-Type: application/json` |

Action answers are `{"status","evidence","mode":"live","url"?}`. `url` is
present only for a Stripe-hosted page (`https://checkout.stripe.com/...` or
`https://billing.stripe.com/...`); the console checks the host again before
showing a link. Refusals are `{"error":"<code>","message":"<text>"}`:

| Status | `error` | When |
|---|---|---|
| 400 | `bad_request` | Body is not exactly `{"confirm":bool}` |
| 404 | `unknown_workflow` | No live workflow with that id |
| 409 | `confirm_mismatch` / `confirmation_required` | A read sent `true`, or a write sent `false` |
| 409 | `already_subscribed` | Pro checkout for an account that has a subscription |
| 409 | `no_customer` | Portal for an account with no Stripe customer |
| 409 | `customer_mismatch` | The linked Stripe customer is not a live customer of this account |
| 413 / 415 | `body_too_large` / `unsupported_media_type` | |
| 502 | `stripe_refused` | Stripe refused, or answered with anything but the expected live object |
| 503 | `live_stripe_unavailable` | `STRIPE_API_KEY` missing or not a live-mode key |
| 503 | `webhook_unavailable` | `STRIPE_WEBHOOK_SECRET` missing, so a payment could not settle |
| 503 | `frontend_url_unavailable` | `FRONTEND_URL` missing or invalid |
| 503 | `price_unavailable` | No single active live product tagged `zpay_plan=pro` (or named "Pro") with an active default price, or Stripe could not be asked (Pro only; [configuration.md](configuration.md#stripe-plans)) |
| 503 | `store_unavailable` | The billing database could not be read |

Every refusal is logged with the operator identity, workflow and code, and
every missing setting is logged by variable name (never its value).

## Live workflows

All act on the operator's own native account: the account whose user ID is
the operator's zero sign in identity UUID.

| id | Kind | Effect |
|---|---|---|
| `live-account` | read | Plan, balance, subscription, whether a Stripe customer is linked. Reads the store directly, so no due grants are applied. |
| `live-transactions` | read | The 10 newest ledger entries of this account. |
| `live-readiness` | read | Which live settings are present, by name only, and the plan-to-product mapping zpay found in live Stripe. |
| `live-credit-purchase` | write | Live Checkout: USD 5.00 once for 500 credit cents. |
| `live-pro-subscription` | write | Live Checkout: Pro, USD 20.00 today and monthly until cancelled, on the default price of the live product tagged `zpay_plan=pro`. |
| `live-billing-portal` | write | Live Customer Portal for this account's customer (invoices, card, cancel at period end). |

How a write runs (`src/handlers/operator_console.rs`,
`src/stripe/client/live.rs`):

1. The live Stripe client is required: `STRIPE_API_KEY` must be `sk_live_` or
   `rk_live_`, and `STRIPE_WEBHOOK_SECRET` must be set. A test key in the live
   slot refuses the action with 503 before anything is sent. The separate test
   account (`STRIPE_TEST_API_KEY`) is never used.
2. `FRONTEND_URL` gives the return addresses: `/checkout/success` and
   `/checkout/cancelled` for Checkout, `/portal/returned` for the Portal. zpay
   serves all three pages itself.
3. The account's Stripe customer: a linked customer is fetched and must be
   live, not deleted, and not bound to another account (`metadata.user_id`).
   An account with none gets a new live customer (`metadata[user_id]`, an
   idempotency key per account) that is saved to the account, the same way
   the zOS Pro flow saves customers.
4. For Pro, the default price of the live product tagged `zpay_plan=pro` is
   looked up ([configuration.md](configuration.md#stripe-plans)), fetched,
   and must be an active **live** USD 20.00 monthly per-unit price.
5. The Checkout session uses fixed terms (amount, currency, card only, no
   promotion codes, one-hour expiry, an idempotency key per click). It must
   come back `livemode: true` with the same customer, mode, account and amount,
   and a `checkout.stripe.com` URL, or the URL is withheld (502).
6. Nothing changes in zpay's ledger when Checkout opens. The signed
   `checkout.session.completed` / invoice webhooks credit the account or
   activate Pro. **A hosted page is not proof of payment**: run the readbacks
   after Stripe confirms.

## Getting the zero sign in token to zpay.zero.tech

zpay has no sign-in page or redirect of its own. It accepts the zero sign in
access token as one `Authorization: Bearer` header or one `access_token`
cookie. To get the token into the browser, this repo adds the minimal piece:

- **Token exchange.** `POST /operator/api/session` with
  `Authorization: Bearer <token>` runs the full operator check. Only on 200
  does it answer `Set-Cookie: access_token=<token>; Max-Age=<seconds until
  exp>; Path=/operator; HttpOnly; Secure; SameSite=Strict`. 401/403/503 set
  nothing. The cookie grants nothing by itself: every request re-verifies the
  token (signature, issuer, audience, freshness, introspection) and the grant.
- **Console form.** The locked console is the zero sign in screen, drawn like
  zauth.zero.tech ([operator-sign-in.md](operator-sign-in.md)). Its "Access
  token" field takes a raw token or a whole `zid.session` value; the console
  sends the token once to the exchange and never stores it in JavaScript.
  "Sign out" clears `zid.session` in this origin and calls
  `DELETE /operator/api/session`.
- **Automatic sign-in.** When the cookie session is missing or rejected, the
  console reads zauth's `zid.session` from this origin's localStorage and, if
  it holds an unexpired token, exchanges it once with no prompt. See
  [operator-sign-in.md](operator-sign-in.md).
- zero sign in tokens live at most 900 seconds, so the console locks when the
  token expires. Sign in again to continue.

What the zero sign in side has to provide:

1. A reachable zauth deployment: `AUTH_BASE_URL` is `https://zauth.zero.tech`;
   `AUTH_ISSUER` must match its `JWT_ISSUER`.
2. Tokens whose `aud` contains `AUTH_AUDIENCE` (`z-billing` by default), not
   `zero-vault`.
3. A way for an operator to get such a token: today, from zauth's login
   response (pasted into the form). For a seamless flow, zauth adds the
   redirect sign-in: the `zpay-operator` client, `/oauth/authorize` and
   `POST /v1/oauth/token`, returning only to
   `https://zpay.zero.tech/operator/api/sign-in/callback`
   ([operator-sign-in.md](operator-sign-in.md#cross-site-sign-in-the-redirect-flow)).
   No shared `.zero.tech` cookie and no CORS change are used.

## Settings

`STRIPE_API_KEY` and `STRIPE_WEBHOOK_SECRET` are secret environment
variables. Everything else here is a constant in
`crates/z-billing-service/src/settings.rs`; [configuration.md](configuration.md)
has the production values.

| Setting | Needed for | If missing |
|---|---|---|
| `OPERATOR_IDENTITY_IDS` | Any operator access | Everyone gets 403 |
| `AUTH_BASE_URL`, `AUTH_ISSUER`, `AUTH_AUDIENCE` | Verifying tokens | 401 or 503; the console stays locked |
| `ZERO_SIGN_IN_AUTHORIZE_URL`, `ZERO_SIGN_IN_CLIENT_ID`, `ZERO_SIGN_IN_REDIRECT_URI` (`ZERO_SIGN_IN_TOKEN_URL` optional) | The redirect sign-in | Off: the token form only |
| `STRIPE_API_KEY` (live key) | All live writes | 503 `live_stripe_unavailable` |
| `STRIPE_WEBHOOK_SECRET` | All live writes (settlement) | 503 `webhook_unavailable` |
| A live product tagged `zpay_plan=pro` whose default price is USD 20 monthly | `live-pro-subscription` | 503 `price_unavailable` |
| `FRONTEND_URL` (production: `https://zpay.zero.tech`) | All live writes, and every user checkout and portal route | 503, logged as `FRONTEND_URL` |
| `CORS_ORIGINS` | Only for browser apps on other origins | No cross-origin access (the console is same-origin) |

### FRONTEND_URL

The `FRONTEND_URL` setting must be an absolute `https` URL (plain `http` only for
`localhost`/`127.0.0.1`), with no user info, query or fragment. A trailing
slash is dropped. There is no fallback: the old default
`http://localhost:3000` is gone. When it is unset or invalid,
`POST /v1/credits/purchase`, `POST /v1/subscriptions/checkout`,
`POST /v1/subscriptions/portal` and the live console writes answer 503 and log
`FRONTEND_URL`. A localhost URL is refused when `STRIPE_API_KEY` is live, so
production never returns customers to localhost. (The zOS-compatible
`POST /api/credits/checkout-session` keeps its own `CREDITS_CHECKOUT_*_URL`
settings and `zero.tech` defaults; it never used `FRONTEND_URL`.)

### CORS_ORIGINS

A list of exact origins: scheme, host and port only, no path and no trailing
slash, for example `&["https://a.example.com", "https://b.example.com"]`.
Empty (production) allows **no** cross-origin access. `*` is no longer accepted: it is ignored and logged, and
so is any entry that is not an exact `http(s)` origin (a path or trailing
slash counts as invalid). Listed origins get credentials; others get no CORS
headers at all. Production answered `Access-Control-Allow-Origin: *` before
this change, so browser apps that call zpay from another origin need their
origin listed.

## Tests

No test calls Stripe or zauth: both are wiremock stand-ins, and the Stripe
client's base URL can only be changed by test code
(`StripeClient::with_base_url_for_tests`).

- `cargo test -p z-billing-service --test operator_console`: 401/403/503 on
  every console route; header claims and a second cookie grant nothing; the
  catalog shape; strict bodies; reads only of the operator's own account;
  test keys, the test account alone, and missing webhook secret or
  `FRONTEND_URL` all refuse live writes with no request reaching Stripe; live
  Checkout and Portal against a Stripe stand-in, including refusing test-mode
  sessions, customers and prices; the cookie exchange; and CORS.
- `cargo test -p z-billing-service --lib stripe::client::live`: fixed offers,
  idempotency scope, live-only sessions, customers and portals, and test keys
  refused before any request.
- `cargo test -p z-billing-service --lib config`: `FRONTEND_URL` and
  `CORS_ORIGINS` parsing.
- `tests/operator_check.rs`, `tests/stripe_test_mode.rs`: the test-mode page
  uses the same operator check.
- `node --test operator-app/test.mjs`: the console accepts `mode: "live"`,
  shows the mode, allows only Stripe-hosted links, and signs in once with a
  pasted token.

## Decisions

These are choices made while building this. Each can be changed later.

- **Operators act on their own account.** The account is the operator's zero
  sign in identity UUID. No input selects another account, so the console
  cannot charge or change someone else's billing. Acting for other customers
  would need a separate, per-action grant.
- **Fixed offers only.** USD 5.00 credits and Pro at USD 20.00 monthly, the
  offers the reviewed prototype defined. No amount comes from the browser.
- **Hosted pages, never inline charges.** Every payment is confirmed by the
  payer on Stripe, and settled only by the signed webhook.
- **Fail closed on settings.** A missing live key, webhook secret,
  `FRONTEND_URL` or Pro price refuses the action and logs the variable name.
- **The supervised prototype was removed.** `handlers/live.rs`,
  `live_customer.rs` and `live_evidence.rs` (test-only, gated by a proxy
  secret and `BILLING_LIVE_*` settings) were a second rule for who is an
  operator. Their fixed-offer Stripe code lives on in
  `src/stripe/client/live.rs`, now built in production. `BILLING_LIVE_*`
  settings are no longer read.
- **The Portal uses the account's default live Portal configuration**, not a
  pinned `bpc_` configuration. Configure cancellation at period end in the
  live Stripe dashboard.
- **Token paste as the minimal sign-in.** A redirect flow needs a zauth
  feature this repo can't confirm. The exchange endpoint works for either.
- **`BILLING_CHECK_ACCOUNT_ID` is no longer read.** The test-mode page uses the
  operator's own account, like the live console.
- **No CORS wildcard.** `*` is ignored even when set explicitly.
