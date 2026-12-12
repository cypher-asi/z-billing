---
name: Find Stripe plan products and prices live
overview: Remove hand-copied Stripe price ids. zpay finds each plan's product in Stripe by `zpay_plan` metadata (falling back to the product name), uses the product's default price, caches it, and maps webhooks back to plans by product.
created_at: 2026-12-12T03:10:11Z
author: 9ec3259243f0b5acdd8106b730642671f02459a57f2f2a1eebba1745d9502f30
model: claude/claude-opus-5-5
machine: aura-rus867-9ec3
todos:
- id: core
  content: settings STRIPE_PLANS + stripe::plans (PlanMap, PlanCatalog) + client list_active_products
  status: pending
- id: wire
  content: Wire AppState, config, checkout, operator console, billing check, webhooks
  status: pending
- id: tests
  content: Unit + mock Stripe tests; update existing tests
  status: pending
- id: docs
  content: docs/configuration.md table and Decisions
  status: pending
- id: ship
  content: cargo test --workspace, clippy, ship
  status: pending
---

# Find Stripe plan products and prices live

Remove hand-copied Stripe price ids. zpay finds each plan's product in Stripe by `zpay_plan` metadata (falling back to the product name), uses the product's default price, caches it, and maps webhooks back to plans by product.

## Todos

- [ ] settings STRIPE_PLANS + stripe::plans (PlanMap, PlanCatalog) + client list_active_products
- [ ] Wire AppState, config, checkout, operator console, billing check, webhooks
- [ ] Unit + mock Stripe tests; update existing tests
- [ ] docs/configuration.md table and Decisions
- [ ] cargo test --workspace, clippy, ship

<!-- end of generated header: edit below -->

## Design

- `settings.rs` drops `StripePriceIds`, `stripe_prices` and `stripe_test_price_pro`. It gets `STRIPE_PLANS`, one `StripePlan { key, name, plan, checkout }` per plan: `pro`/"Pro" (USD 20), `crusader`/"Crusader" (USD 60), `sage`/"Z Sage" (USD 200), and `legacy_pro`/"Legacy Pro", which only maps webhooks, is optional and is never offered at checkout. Code keeps no Stripe ids.
- New `stripe::plans` module:
  - `PlanMap::resolve(plans, products)` matches each plan to one active product. First it looks for metadata `zpay_plan` equal to the key, compared exactly after trimming. If no product carries that metadata, it looks for a product name equal to the plan's name, ignoring case, among untagged products only. Two or more matches is ambiguous. The plan's price is the product's active `default_price`.
  - `PlanCatalog` caches the map per Stripe account (live and test) and refreshes it when a request needs it and the copy is older than 5 minutes. A failed fetch is retried after 30 s, and the last good map is kept. Each fetch times out after 10 s. Nothing happens at startup.
  - Every refresh writes one info log line with the plan-to-product mapping. A missing, ambiguous or priceless offered plan is logged as an error. A missing `legacy_pro` is logged at debug level only.
- `StripeClient::list_active_products` calls `GET /products?active=true&expand[]=data.default_price` and follows pages.
- Checkout (`/v1/subscriptions/checkout`, zOS `zero-pro`, the console's live Pro action, billing check) takes the price from the map. If the plan can't be resolved, checkout answers 503 with the reason.
- Webhooks: the map is resolved before the event is claimed. If Stripe can't be reached and no earlier map exists, the webhook answers 503 so Stripe retries. Plans are found by `price.product`, which also works for older prices of the same product. If an event carries no product, the price id is matched against the default prices instead. Invoice lines also read `pricing.price_details`.
- Operator console readiness shows the resolved mapping.

## Tests
- Unit tests for `PlanMap` covering metadata, name, ambiguous, no match, a product with no price, and a missing `legacy_pro` that blocks nothing.
- Wiremock tests for `PlanCatalog` covering resolving a price, refreshing after the default price changes (paused clock), and an unreachable Stripe.
- A webhook test that maps an old price of a product back to its plan.
- Existing tests are updated to use a fixed catalog or a mock `/products`.

## Docs
`docs/configuration.md` gets the plan table, what the user must give (metadata on products only) and the Decisions.
