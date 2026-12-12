---
name: Non-secret config as code constants
overview: Move zpay's non-secret settings out of environment variables into reviewed constants in crates/z-billing-service/src/settings.rs; only secrets stay in the environment.
created_at: 2026-12-12T02:16:06Z
author: 6d07fa0a6b1c2c79744d98e2598c4be0f604a72bc5a2030daf33635abc1066a7
model: claude/claude-opus-5-5
machine: aura-rus861-6d07
todos:
- id: settings
  content: Add settings.rs with PRODUCTION/LOCAL constants and the local-dev feature
  status: pending
- id: config
  content: Rebuild ServiceConfig::from_env from settings plus secret env vars
  status: pending
- id: handlers
  content: Read prices and billing check from config in subscriptions, webhooks, operator, operator_console
  status: pending
- id: tests
  content: Update tests and the vercel bridge script
  status: pending
- id: docs
  content: Update README and docs to list only secret env vars; changelog if present
  status: pending
- id: ship
  content: cargo test, clippy, git_ship
  status: pending
---

# Non-secret config as code constants

Move zpay's non-secret settings out of environment variables into reviewed constants in crates/z-billing-service/src/settings.rs; only secrets stay in the environment.

## Todos

- [ ] Add settings.rs with PRODUCTION/LOCAL constants and the local-dev feature
- [ ] Rebuild ServiceConfig::from_env from settings plus secret env vars
- [ ] Read prices and billing check from config in subscriptions, webhooks, operator, operator_console
- [ ] Update tests and the vercel bridge script
- [ ] Update README and docs to list only secret env vars; changelog if present
- [ ] cargo test, clippy, git_ship

<!-- end of generated header: edit below -->

## Approach

A new module `crates/z-billing-service/src/settings.rs` holds a `Settings` struct of non-secret values and two constants: `PRODUCTION` (what zpay.zero.tech runs) and `LOCAL` (developer machine). The binary picks `PRODUCTION` unless it is built with the `local-dev` Cargo feature, so no runtime switch can flip production. Tests keep building `ServiceConfig` directly.

`ServiceConfig::from_env()` becomes settings plus secrets: it reads only secret variables (Stripe keys and webhook secrets, `ZPAY_API_KEY`/`SERVICE_API_KEY`, `DATABASE_URL`, internal tokens, admin and third-party keys). `DATABASE_URL` is still required at start.

## Settings moved into code

- zero sign in: `AUTH_BASE_URL` = `https://zauth.zero.tech` (serves the JWKS today), `AUTH_AUDIENCE` = `z-billing`, `AUTH_ISSUER` (from zauth's production config if known, else the base URL), and the redirect sign-in values (prepared, off until zauth serves `/oauth/authorize`).
- `OPERATOR_IDENTITY_IDS`: placeholder, empty list, so nobody is an operator until the user supplies UUIDs.
- `FRONTEND_URL` = `https://zpay.zero.tech` (zpay serves `/checkout/success` and `/checkout/cancelled`).
- `CORS_ORIGINS`: empty (production answers no origin today; the console is same-origin).
- Stripe prices `STRIPE_PRICE_PRO`, `_PRO_LEGACY`, `_CRUSADER`, `_SAGE`, `STRIPE_TEST_PRICE_PRO`: placeholders `None`. Handlers read them from config instead of the environment. With no plan price configured, subscription webhooks skip plan changes instead of downgrading anyone to Mortal.
- `BILLING_CHECK_ENABLED`/`BILLING_CHECK_ORIGIN` become one `billing_check_origin: Option` (off in production, matching today's 404).
- `LISTEN_ADDR`, `MAX_BODY_BYTES`, `REQUEST_TIMEOUT_SECONDS`, `ZOS_API_URL` (`https://zosapi.zero.tech`, used only when the secret `ZOS_API_INTERNAL_TOKEN` is set).

## Left in the environment and reported

The zOS/Wilder compatibility settings (`STRIPE_ZERO_PRO_PRICE_ID`, credit tier prices, `CREDITS_*`, `WILDER_PACKS_*`, `AUTH_AUTH0_*`, grant amounts) and the Lago URL have unknown production values that drive live payments. They stay as they are and are listed in the report for the user.

## Docs and tests

README, operator docs and deploy notes list only secret variables plus a pointer to `settings.rs`. Tests that set price or billing-check variables set config fields instead. Run `cargo test --workspace` and clippy.
