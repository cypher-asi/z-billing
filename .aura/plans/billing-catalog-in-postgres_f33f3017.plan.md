---
name: Billing catalog in Postgres
overview: Add projects, products and product types to zpay's Postgres store, link existing billing records to products without altering existing tables, and expose public read endpoints plus operator-only write endpoints.
created_at: 2026-12-11T23:29:04Z
author: 8a6baf4380599e29b3e85c5dd2188bc590e7600139cbf11b50dc16312864de98
model: claude/claude-opus-5-5
machine: aura-rus859-8a6b
todos:
- id: migration
  content: Write 0018_billing_catalog.sql with tables, seeds and links
  status: pending
- id: store
  content: Add catalog module, Catalog trait, PgStore and MemoryStore impls, StoreError::Conflict
  status: pending
- id: http
  content: Add catalog handlers and wire one merge line in routes.rs
  status: pending
- id: tests
  content: Store and service tests, memory and Postgres
  status: pending
- id: docs
  content: docs/billing-catalog.md and migration list update
  status: pending
- id: ship
  content: cargo test/clippy, Postgres tests, git_ship
  status: pending
---

# Billing catalog in Postgres

Add projects, products and product types to zpay's Postgres store, link existing billing records to products without altering existing tables, and expose public read endpoints plus operator-only write endpoints.

## Todos

- [ ] Write 0018_billing_catalog.sql with tables, seeds and links
- [ ] Add catalog module, Catalog trait, PgStore and MemoryStore impls, StoreError::Conflict
- [ ] Add catalog handlers and wire one merge line in routes.rs
- [ ] Store and service tests, memory and Postgres
- [ ] docs/billing-catalog.md and migration list update
- [ ] cargo test/clippy, Postgres tests, git_ship

<!-- end of generated header: edit below -->

## Context

RocksDB removal (q55) has already landed on `main`, so this branch starts from it. Production applies migrations separately from deploys (`docs/vercel-rust-preview.md`), so the new migration must be purely additive and nothing existing may read the new tables.

## Schema (`0018_billing_catalog.sql`)

- `billing_product_types(key, name, created_at)`: a lookup table, not a Postgres enum or CHECK, so a new type is one row (via migration or operator endpoint). Seeded `one_time`, `subscription`, `auto_buy`.
- `billing_projects(id, slug unique, name, status active|archived, timestamps)`.
- `billing_products(id, project_id -> projects, slug globally unique, name, product_type -> types, status, timestamps)`.
- `billing_product_links(source, key) -> product_id`: ties existing records to products by the discriminator they already carry, so no existing table gets a column, trigger, view dependency or rewrite. Sources: `stripe_price_env` (env var name such as `STRIPE_PRICE_PRO`), `stripe_price` (price id), `native_subscription_plan` (`accounts.subscription->>'plan'`), `native_credit_transaction` (`credit_transactions.transaction_type`), `compat_subscription_type`, `compat_credit_checkout` (`all`), `compat_order_product`, `wilder_autobuy` (`all`).
- Seeds: ZERO with ZERO Pro (subscription; links `STRIPE_PRICE_PRO`, plan `pro`/legacy `standard`, compat type `ZERO`) and ZERO Credits (one_time; native `purchase`/`auto_refill`, compat credit checkouts). Wilder World with Wilder Packs (one_time; compat order `pack`) and Wilder Packs Auto-buy (auto_buy; wilder autobuys). AURA and unknown Wilder items (vehicle, store, WILDER subscription) are left for operators.

## Store (`z-billing-store`)

- New module `catalog` with validated newtypes (`Slug`, `ProductTypeKey`), domain types, input types and a `Catalog` trait (list/get/create/update for types, projects, products; list/put/delete links; resolve a record to its product; count linked records per product).
- `Store` gets one default method `catalog() -> Option<&dyn Catalog>` returning `None`, so the hand-written test stores in the service tests keep compiling. `PgStore` and `MemoryStore` return `Some(self)`; `MemoryStore` seeds the same rows as the migration.
- New `StoreError::Conflict` for duplicate slugs/keys; `ApiError` maps it to 409.

## HTTP (`z-billing-service/src/handlers/catalog.rs`)

- Public reads: `GET /v1/catalog/product-types`, `/v1/catalog/projects`, `/v1/catalog/projects/:slug` (with products), `/v1/catalog/products?project=`, `/v1/catalog/products/:slug`.
- Operator only (the `Operator` extractor, same 401/403/503 as the console, responses `no-store`): `POST /operator/api/catalog/product-types`, `POST /operator/api/catalog/projects`, `PATCH .../projects/:slug`, `POST .../products`, `PATCH .../products/:slug`, `GET`/`PUT /operator/api/catalog/links`, `DELETE .../links/:source/:key`, `GET /operator/api/catalog/records`.
- `routes.rs` gets one `.merge(...)` line plus doc lines. No changes to `state.rs` or `config.rs`.

## Tests and docs

- Store unit tests for `MemoryStore` catalog and newtype validation; `sqlx::test` Postgres tests (ignored with "requires disposable PostgreSQL", picked up by `scripts/test-postgres.py`) for migration seeds, CRUD, conflicts and record counts against existing tables.
- Service HTTP tests over `MemoryStore` (public reads, operator gate 401/403, writes) and one over Postgres.
- `docs/billing-catalog.md` with the model, link sources and a Decisions section; update the migration list in `docs/vercel-rust-preview.md`.
