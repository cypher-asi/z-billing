# Billing catalog

zpay keeps a catalog of what it bills for, in PostgreSQL, so every billing
record can be organised by **project** and **product**:

- A **project** is a business line: ZERO, Wilder World, AURA.
- A **product** belongs to exactly one project: ZERO Pro under ZERO, Wilder
  Packs under Wilder World.
- Every product has a **product type**: one-time purchase, subscription or
  auto-buy. The set is a table, so adding a type is one row.
- A **product link** ties existing billing records to a product, by the value
  each record already carries (a plan name, a ledger entry type, an order
  product, a Stripe price setting).

```mermaid
erDiagram
    billing_projects ||--o{ billing_products : owns
    billing_product_types ||--o{ billing_products : "is the type of"
    billing_products ||--o{ billing_product_links : "is linked by"
    billing_product_links }o..o{ existing_billing_records : "selects by source + key"
```

Code: migration `crates/z-billing-store/migrations/0018_billing_catalog.sql`,
store `crates/z-billing-store/src/catalog.rs` (the `Catalog` trait, reached
through `Store::catalog()`, implemented by `PgStore` and `MemoryStore`), HTTP
`crates/z-billing-service/src/handlers/catalog.rs`.

## Tables

| Table | Key | Columns |
|---|---|---|
| `billing_product_types` | `key` | `name`, `created_at` |
| `billing_projects` | `id`, unique `slug` | `name`, `status` (`active`/`archived`), `created_at`, `updated_at` |
| `billing_products` | `id`, unique `slug` | `project_id`, `name`, `product_type`, `status`, `created_at`, `updated_at` |
| `billing_product_links` | (`source`, `key`) | `product_id`, `created_at` |

Value rules, enforced by the Rust newtypes and by CHECK constraints:

- **Slug** (projects and products): lowercase letters and digits in words joined
  by single hyphens, at most 64 bytes, e.g. `zero-pro`.
- **Product type key**: a lowercase letter, then lowercase letters, digits or
  underscores, at most 64 bytes, e.g. `auto_buy`.
- **Name**: 1 to 200 characters, no surrounding spaces or control characters.
- **Link key**: 1 to 255 bytes, no surrounding spaces or control characters.

## Link sources

A link `(source, key) -> product` says: every record of `source` whose
discriminator equals `key` belongs to that product. One `(source, key)` has at
most one product.

| Source | Key is | Records |
|---|---|---|
| `stripe_price_env` | a former price setting name, e.g. `STRIPE_PRICE_PRO` | the price of that plan; the price is now looked up in Stripe by product metadata ([configuration.md](configuration.md#stripe-plans)), and the key is kept as a stable name |
| `stripe_price` | a Stripe price id, e.g. `price_123` | a price not held in a setting |
| `native_subscription_plan` | `accounts.subscription->>'plan'`, e.g. `pro` | native subscriptions |
| `native_credit_transaction` | `credit_transactions.transaction_type`, e.g. `purchase` | native ledger entries |
| `compat_subscription_type` | `compat_subscriptions.type`: `ZERO` or `WILDER` | zOS-compatible subscriptions |
| `compat_credit_checkout` | always `all` | zOS-compatible credit purchases |
| `compat_order_product` | `compat_orders.product`: `vehicle`, `pack` or `store` | zOS-compatible orders |
| `wilder_autobuy` | always `all` | Wilder Packs auto-buys |

## Seeded catalog

| Project | Product | Type | Links |
|---|---|---|---|
| ZERO (`zero`) | ZERO Pro (`zero-pro`) | subscription | `stripe_price_env STRIPE_PRICE_PRO`, `native_subscription_plan pro` and legacy `standard`, `compat_subscription_type ZERO` |
| ZERO (`zero`) | ZERO Credits (`zero-credits`) | one_time | `native_credit_transaction purchase` and `auto_refill`, `compat_credit_checkout all` |
| Wilder World (`wilder-world`) | Wilder Packs (`wilder-packs`) | one_time | `compat_order_product pack` |
| Wilder World (`wilder-world`) | Wilder Packs Auto-buy (`wilder-packs-autobuy`) | auto_buy | `wilder_autobuy all` |

Left unlinked until an operator decides which product they are: native plans
`crusader` and `sage`, `compat_subscription_type WILDER`, and
`compat_order_product vehicle` and `store`. Ledger entries that are not
purchases (usage, grants, refunds) are not products and stay unlinked. AURA has
no seeded products.

## API

Reads are public: the catalog holds no account data. Responses use snake_case
fields and the usual error envelope `{"error": {"code", "message"}}`.

| Route | Answer |
|---|---|
| `GET /v1/catalog/product-types` | `{"product_types": [...]}` |
| `GET /v1/catalog/projects` | `{"projects": [...]}` |
| `GET /v1/catalog/projects/:slug` | the project with `"products": [...]` |
| `GET /v1/catalog/products[?project=slug]` | `{"products": [...]}` |
| `GET /v1/catalog/products/:slug` | the product |

Writes and links are operator only. They use the operator console's check
(zero sign in plus `OPERATOR_IDENTITY_IDS`, see
[operator-identity.md](operator-identity.md)): 401 signed out, 403 without the
grant, 503 when zero sign in cannot be reached, checked before the body is
read. Answers are `Cache-Control: no-store`, bodies must be
`application/json` (415 otherwise) and unknown fields are refused (422). Each
write is logged with the operator's identity.

| Route | Body | Answer |
|---|---|---|
| `POST /operator/api/catalog/product-types` | `{"key", "name"}` | 201 type; 409 if the key exists |
| `POST /operator/api/catalog/projects` | `{"slug", "name"}` | 201 project; 409 if the slug exists |
| `PATCH /operator/api/catalog/projects/:slug` | `{"name"?, "status"?}` | 200 project |
| `POST /operator/api/catalog/products` | `{"project", "slug", "name", "product_type"}` | 201 product; 404 for a missing project or type; 409 if the slug exists |
| `PATCH /operator/api/catalog/products/:slug` | `{"project"?, "name"?, "product_type"?, "status"?}` | 200 product |
| `GET /operator/api/catalog/links[?product=slug]` | | `{"links": [...]}` |
| `PUT /operator/api/catalog/links` | `{"source", "key", "product"}` | 200 link; sets or re-points it |
| `DELETE /operator/api/catalog/links/:source/:key` | | 204; 404 if absent |
| `GET /operator/api/catalog/records` | | `{"records": [{"product", "source", "records"}]}`: how many existing records each product's links select |

## Releasing

`0018` creates four tables and seeds them; it does not alter, lock or add
triggers to any existing table, and nothing that existed before reads the new
tables, so existing API behaviour does not change whether or not it has been
applied. Like every migration, the release applies it to production before
deploying (see [production-migrations.md](production-migrations.md)). Until
then the catalog routes answer 500. The seeds use `ON CONFLICT DO NOTHING`.

## Decisions

These are the choices made when the catalog was built. Each can be changed
later with an additive migration.

1. **Links, not new columns on billing tables.** Existing records are tied to
   products through `billing_product_links`, keyed by the discriminator each
   record already has. No existing table gets a column, trigger or rewrite, and
   the append-only tables (`compat_credit_ledger`, `compat_credit_checkouts`,
   `compat_debits`) stay untouched. New kinds of billing records join by adding
   a link source.
2. **Product types are rows, not an enum.** `billing_product_types` is a lookup
   table referenced by a foreign key. A new type (for example `bundle`) is one
   `POST /operator/api/catalog/product-types`, with no deploy.
3. **Link sources are a fixed list.** A new source needs code that knows where
   its records live, so the list is a CHECK constraint and a Rust enum, changed
   together in a migration.
4. **A product has one type.** Wilder Packs bought once and Wilder Packs bought
   on a schedule are two products (`wilder-packs`, one_time;
   `wilder-packs-autobuy`, auto_buy), so a record's product also tells its type.
5. **Slugs are the address and never change.** Product slugs are unique across
   projects, so `/products/:slug` needs no project. Names can be changed.
6. **Nothing is deleted.** Projects and products are archived (`status`), which
   keeps every link and historical record resolvable. Only links can be
   deleted, by an operator.
7. **Stripe prices are linked by name.** zpay looks the live price up in
   Stripe (the default price of the product tagged `zpay_plan=pro`; see
   [configuration.md](configuration.md#stripe-plans)), so it is in neither the
   code nor the database, and the seed links the stable name `STRIPE_PRICE_PRO`. A price that is not in a setting can be linked by
   id with the `stripe_price` source.
8. **Seeds cover ZERO and Wilder World only where the mapping is certain.**
   ZERO Pro and ZERO Credits, and Wilder Packs (one-time and auto-buy), which
   the user named. Records whose product is not known yet are left unlinked
   rather than guessed; the records endpoint shows what each link selects.
9. **Reads are public, links are operator only.** Projects, products and types
   are a public catalog. Links name internal tables and settings, so listing
   them is operator only, as are the record counts.
10. **The record counts are computed on request.** `GET
    /operator/api/catalog/records` runs one grouped query over the linked
    tables; ledger entries are filtered to linked types first. There is no
    database view, so no existing table gains a dependent object.
11. **Same contract in memory.** `MemoryStore` seeds the same rows, so service
    tests see the production catalog; it counts only the native records it
    holds. The contract tests run against both stores
    (`crates/z-billing-store/tests/catalog.rs`).
