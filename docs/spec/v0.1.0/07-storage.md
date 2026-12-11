# Z-Billing v0.1.0 - Storage Layer

This document specifies the storage layer. PostgreSQL is zpay's database; the
service requires `DATABASE_URL` and refuses to start without it.

## Overview

The `z-billing-store` crate provides:

- **`Store` trait**: the storage interface used by the service's handlers
- **`PgStore`**: the PostgreSQL implementation, built on `sqlx`
- **`postgres::conn`**: the same SQL as free async functions over a
  caller-owned `PgConnection`, so a caller can run several operations in one
  database transaction
- **`MemoryStore`**: an in-process test double (see [MemoryStore](#memorystore))
- **Migrations**: SQL files in `crates/z-billing-store/migrations/`

## Architecture

```
┌─────────────────────────────────────────────────────────────────────────────┐
│                              z-billing-store                                │
└─────────────────────────────────────────────────────────────────────────────┘

  ┌──────────────────┐              ┌──────────────────┐
  │   Store Trait    │◀─────────────│     PgStore      │──▶ PostgreSQL (sqlx pool)
  │                  │ implements   │                  │
  │                  │              └────────┬─────────┘
  │                  │                       │ delegates to
  │                  │              ┌────────▼─────────┐
  │                  │              │  postgres::conn  │  free functions on a
  │                  │              │                  │  caller-owned connection
  │                  │              └──────────────────┘
  │                  │              ┌──────────────────┐
  │                  │◀─────────────│   MemoryStore    │  tests only, nothing
  └──────────────────┘ implements   │   (in-process)   │  persisted
                                    └──────────────────┘
```

## Tables

Migrations create the tables below. Money is `BIGINT` cents; timestamps are
`TIMESTAMPTZ`; structured fields (`subscription`, `auto_refill`, usage
`source`/`metric`, `metadata`) are `JSONB`.

### Core tables

| Table                  | Primary key  | Purpose                                              |
|------------------------|--------------|------------------------------------------------------|
| `accounts`             | `user_id` (`UUID`) | One billing account per user: balance, lifetime totals, subscription, auto-refill, Stripe/Lago customer IDs, ZERO Pro flag, `referred_by`, signup/daily/monthly grant timestamps |
| `credit_transactions`  | `id` (`TEXT`, ULID string) | Credit ledger. `user_id` references `accounts(user_id)`; stores `amount_cents`, `transaction_type`, `balance_after_cents`, `description`, `metadata`, `created_at` |
| `usage_events`         | `event_id` (`TEXT`) | Processed usage events, kept for idempotency. `user_id`, optional `agent_id`, `source`, `metric`, `quantity` (`DOUBLE PRECISION`), `cost_cents`, `event_timestamp`, `metadata` |
| `processed_webhooks`   | `event_id` (`TEXT`) | Webhook replay protection: `event_id`, `source`, `processed_at` |

See `02-identifiers.md` for how ids map to column types.

### Indexes

| Index                              | Table                | Columns                         |
|------------------------------------|----------------------|---------------------------------|
| `idx_credit_transactions_user_id`  | `credit_transactions`| `(user_id, created_at DESC)`    |
| `idx_usage_events_user_id`         | `usage_events`       | `(user_id, event_timestamp DESC)` |

Primary keys on `event_id` (usage events, webhooks) and `user_id` (accounts)
provide the uniqueness that the idempotency rules below rely on.

### Compatibility and scheduler tables

Later migrations add tables for the payments compatibility API and the Wilder
auto-buy scheduler. They are used through the service's own SQL (via
`Store::payments_pool`), not through the `Store` trait:

| Tables                                                                 | Purpose                                              |
|------------------------------------------------------------------------|------------------------------------------------------|
| `compat_credit_checkouts`, `compat_credit_ledger`, `compat_debits`     | Immutable checkout quotes, credit fulfillment ledger and debits. Triggers reject `UPDATE`, `DELETE` and `TRUNCATE`, so these records are append-only |
| `compat_customers`, `compat_subscriptions`, `compat_orders`            | Legacy ZERO identities (string ids), subscriptions and paid orders |
| `wilder_packs_autobuys`, `wilder_packs_autobuy_runs`, `wilder_autobuy_scheduler_claims` | Auto-buy configuration, run history and durable scheduler claims |
| `stripe_test_events`, `stripe_test_customers`                          | Stripe test-mode records, kept apart from live billing tables |

### Migrations

- Files live in `crates/z-billing-store/migrations/` and are named
  `NNNN_description.sql`. The numbering has gaps (there is no `0008` or
  `0013`).
- The service embeds them with `sqlx::migrate!("../z-billing-store/migrations")`
  and runs them against the connection pool at startup, before it serves
  requests. A migration failure stops startup.
- Integration tests use `#[sqlx::test(migrations = "../z-billing-store/migrations")]`
  to get a fresh database per test.

## Store Trait

All `Store` methods are synchronous and return `Result<T, StoreError>`.
`PgStore` bridges them to async `sqlx` calls with
`tokio::task::block_in_place` and `Handle::block_on`, so it must be called
from within a multi-threaded Tokio runtime.

### Interface Definition

```rust
pub trait Store: Send + Sync {
    /// The PostgreSQL pool, for transactional code (default: None).
    fn payments_pool(&self) -> Option<&sqlx::PgPool>;

    // Account Operations
    // Insert if absent; never overwrites an existing row (see 03-accounts.md).
    fn create_account(&self, account: &Account) -> Result<bool>;
    // Set only the patched non-money fields.
    fn update_account(&self, user_id: &UserId, patch: &AccountPatch) -> Result<Account>;
    fn get_or_create_account(&self, user_id: &UserId) -> Result<Account>;
    fn get_account(&self, user_id: &UserId) -> Result<Option<Account>>;
    fn find_account_by_stripe_customer(&self, customer_id: &str) -> Result<Option<Account>>;
    fn delete_account(&self, user_id: &UserId) -> Result<()>;
    #[deprecated] fn update_balance(&self, user_id: &UserId, delta_cents: i64) -> Result<i64>;

    // Transaction Operations
    fn put_transaction(&self, transaction: &CreditTransaction) -> Result<()>;
    fn get_transaction(&self, transaction_id: &TransactionId) -> Result<Option<CreditTransaction>>;
    fn list_transactions_by_user(
        &self,
        user_id: &UserId,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<CreditTransaction>>;
    fn sum_monthly_allowance_since(&self, user_id: &UserId, since: DateTime<Utc>) -> Result<i64>;
    fn has_referral_bonus(&self, user_id: &UserId) -> Result<bool>;

    // Usage Event Operations
    fn has_usage_event(&self, event_id: &str) -> Result<bool>;
    fn put_usage_event(&self, event: &UsageEvent) -> Result<()>;
    fn get_usage_event(&self, event_id: &str) -> Result<Option<UsageEvent>>;

    // Webhook Idempotency
    fn has_webhook_event(&self, event_id: &str) -> Result<bool>;
    fn record_webhook_event(&self, event_id: &str, source: &str) -> Result<()>;

    // Compound Operations
    fn settle_native_checkout(
        &self,
        session_id: &str,
        user_id: &UserId,
        amount_cents: i64,
        description: String,
    ) -> Result<Option<CreditTransaction>>;
    fn process_usage(&self, event: &UsageEvent, transaction: &CreditTransaction) -> Result<i64>;
    fn add_credits(
        &self,
        user_id: &UserId,
        amount_cents: i64,
        transaction: &CreditTransaction,
    ) -> Result<i64>;
}
```

`get_or_create_account` has a default implementation: `create_account` (which
is a no-op when the row exists) followed by `get_account`.

### Operation notes

- `create_account` is `INSERT … ON CONFLICT (user_id) DO NOTHING` and returns
  whether it inserted a row.
- `update_account` is a single `UPDATE … RETURNING *` that sets only the
  fields named in the `AccountPatch` plus `updated_at`. It never writes
  `balance_cents` or the lifetime totals. Returns `NotFound` if there is no
  such account.
- `delete_account` deletes the `accounts` row and returns `NotFound` if none
  was deleted. `credit_transactions.user_id` is a foreign key without
  `ON DELETE CASCADE`, so deleting an account that has ledger entries fails
  with a `Database` error.
- `update_balance` (deprecated) applies one `UPDATE … SET balance_cents =
  balance_cents + $delta`. It writes no ledger entry and leaves the lifetime
  totals alone; use `add_credits` or `process_usage`.
- `put_transaction` inserts one `credit_transactions` row. It does not touch
  the account balance.
- `list_transactions_by_user` returns the user's rows ordered by `created_at
  DESC` (newest first), with `LIMIT`/`OFFSET`; the
  `(user_id, created_at DESC)` index serves it.
- `sum_monthly_allowance_since` sums `amount_cents` of `monthly_allowance`
  rows at or after a timestamp; `has_referral_bonus` checks for any
  `referral_bonus` row.
- `put_usage_event` is `INSERT … ON CONFLICT (event_id) DO NOTHING`.
- `record_webhook_event` is `INSERT INTO processed_webhooks … ON CONFLICT
  (event_id) DO NOTHING`; it returns `Ok` whether or not the id was already
  present.
- `settle_native_checkout` has a default that returns an error ("atomic
  native checkout settlement unsupported"). `PgStore` does not override it;
  on PostgreSQL the service settles checkouts inside a ledger transaction
  instead (see below).

## Compound Operations and Atomicity

`PgStore::process_usage` and `PgStore::add_credits` each open a database
transaction (`pool.begin()`), run the matching `postgres::conn` function and
commit. If any statement fails, the transaction is dropped and everything
rolls back.

### process_usage

```
process_usage(event, transaction)           (one database transaction)
│
├── SELECT EXISTS(usage_events WHERE event_id)
│   └── If exists → DuplicateEvent error
│
├── SELECT balance_cents FROM accounts WHERE user_id … FOR UPDATE
│   ├── If no row → NotFound error
│   └── If balance < event.cost_cents → InsufficientCredits error
│
├── UPDATE accounts SET balance_cents = balance_cents - cost,
│                       lifetime_used_cents = lifetime_used_cents + cost
├── INSERT credit_transactions   (balance_after_cents = the new balance)
├── INSERT usage_events
└── COMMIT → returns the new balance
```

The `FOR UPDATE` row lock serializes concurrent charges to one account, so
the balance check and the deduction cannot interleave with another charge.
The `usage_events` primary key makes a replayed `event_id` impossible to
store twice. If two requests with the same `event_id` race past the initial
existence check, the second one waits on the row lock, then fails on its
`usage_events` insert and rolls back without charging; in that case the
caller sees a `Database` error rather than `DuplicateEvent`.

### add_credits

```
add_credits(user_id, amount_cents, transaction)   (one database transaction)
│
├── UPDATE accounts SET balance_cents = balance_cents + amount,
│                       lifetime_purchased_cents = lifetime_purchased_cents + amount
│   WHERE user_id … RETURNING balance_cents
│   └── If no row → NotFound error
├── INSERT credit_transactions   (balance_after_cents = the new balance)
└── COMMIT → returns the new balance
```

The stored `balance_after_cents` is always the balance returned by the
`UPDATE`, not the value carried in the `CreditTransaction` argument.

### Ledger transactions and webhook idempotency

The service's native Stripe webhook handlers call `postgres::conn` directly
inside one `sqlx` transaction (`handlers/webhook_ledger.rs`):

1. The transaction first claims the webhook event with
   `INSERT INTO processed_webhooks … ON CONFLICT (event_id) DO NOTHING`. If no
   row was inserted, the event was already processed and the handler stops.
2. Account reads take the row lock (`SELECT … FOR UPDATE`); writes use
   `conn::update_account` and `conn::add_credits`; checkouts are settled by
   claiming `native:stripe:checkout:{session}` in `processed_webhooks` and then
   calling `conn::add_credits`.
3. On commit, the claim, the credits and the account patches become visible
   together. If the handler drops the transaction, all of them roll back,
   including the claim, so the provider's retry is processed again.

Lazy grants (signup, daily, monthly backstop) use the same transaction type
without an event claim. See `03-accounts.md`.

## Error Types

```rust
pub enum StoreError {
    /// Database operation failed.
    Database(String),

    /// Serialization/deserialization failed.
    Serialization(String),

    /// Record not found.
    NotFound { entity: &'static str, id: String },

    /// Insufficient credits for operation.
    InsufficientCredits { balance: i64, required: i64 },

    /// Duplicate event (idempotency check failed).
    DuplicateEvent { event_id: String },
}
```

`sqlx` errors are converted to `StoreError::Database` carrying the error's
message.

## PgStore

### Initialization

The service builds the pool and migrates before constructing the store:

```rust
let pool = sqlx::postgres::PgPoolOptions::new()
    .max_connections(20)
    .connect(database_url)   // DATABASE_URL
    .await?;

sqlx::migrate!("../z-billing-store/migrations").run(&pool).await?;

let store: Arc<dyn Store> = Arc::new(PgStore::new(pool));
```

### Thread Safety

`PgStore` is `Clone` (it wraps a `PgPool`) and `Send + Sync`; share it across
threads as `Arc<dyn Store>`. Each call acquires its own connection from the
pool.

### Row mapping

Rows are read into private `AccountRow`, `TransactionRow` and `UsageEventRow`
structs (`sqlx::FromRow`) and converted into the `z-billing-core` types.
JSONB columns are decoded with `serde_json`. A JSONB value or transaction
type that does not parse falls back to a default (no subscription, no
auto-refill, `Purchase`, an `unknown` usage source/metric) rather than
failing the read.

## Usage Example

```rust
use z_billing_store::{PgStore, Store};
use z_billing_core::{UserId, Account, CreditTransaction};

let store = PgStore::new(pool);   // pool already migrated

// Create an account (no-op if it exists)
let user_id = UserId::generate();
store.create_account(&Account::new(user_id))?;

// Add credits
let tx = CreditTransaction::purchase(
    user_id,
    5000,  // credits
    5000,  // balance after
    "Initial purchase".into(),
);
store.add_credits(&user_id, 5000, &tx)?;

// Get balance
let account = store.get_account(&user_id)?.unwrap();
println!("Balance: {} credits", account.balance_cents);

// List transactions, newest first
let transactions = store.list_transactions_by_user(&user_id, 10, 0)?;
```

## MemoryStore

`MemoryStore` implements `Store` entirely in process memory behind a single
mutex. It is a test double used by the service's HTTP tests and for local
runs that should not need a database. It is not a production backend:
nothing is persisted, and it reports no `payments_pool`, so the
PostgreSQL-only payments compatibility code does not run against it. It
mirrors `PgStore`'s observable behavior (same errors, same lifetime-total
bookkeeping, newest-first transaction order); tests that depend on real row
locking or transactions run against PostgreSQL.
