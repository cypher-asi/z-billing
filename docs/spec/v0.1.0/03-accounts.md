# Z-Billing v0.1.0 - Account Domain

This document specifies the account structure, subscriptions, and plans.

## Account

A billing account for a user, tracking balance and subscription status.

### Structure

```rust
pub struct Account {
    /// The user ID (from Zero-ID)
    pub user_id: UserId,
    
    /// Current Z Credit balance in cents (1 Z Credit = $0.01)
    pub balance_cents: i64,
    
    /// Lifetime credits purchased (in cents)
    pub lifetime_purchased_cents: i64,
    
    /// Lifetime credits granted from subscriptions (in cents)
    pub lifetime_granted_cents: i64,
    
    /// Lifetime credits used (in cents)
    pub lifetime_used_cents: i64,
    
    /// Current subscription, if any
    pub subscription: Option<Subscription>,
    
    /// Auto-refill configuration, if enabled
    pub auto_refill: Option<AutoRefill>,
    
    /// Lago customer ID for usage reporting
    pub lago_customer_id: Option<String>,
    
    /// Stripe customer ID for payments
    pub stripe_customer_id: Option<String>,
    
    /// When the account was created
    pub created_at: DateTime<Utc>,
    
    /// When the account was last updated
    pub updated_at: DateTime<Utc>,
}
```

### JSON Example

```json
{
  "user_id": "550e8400-e29b-41d4-a716-446655440000",
  "balance_cents": 4500,
  "lifetime_purchased_cents": 10000,
  "lifetime_granted_cents": 5000,
  "lifetime_used_cents": 10500,
  "subscription": {
    "plan": "standard",
    "status": "active",
    "current_period_start": "2025-01-01T00:00:00Z",
    "current_period_end": "2025-02-01T00:00:00Z",
    "lago_subscription_id": "sub_abc123",
    "created_at": "2024-06-15T10:30:00Z"
  },
  "auto_refill": {
    "enabled": true,
    "trigger_below_cents": 500,
    "refill_amount_cents": 2500
  },
  "lago_customer_id": "cus_lago_xyz",
  "stripe_customer_id": "cus_stripe_abc",
  "created_at": "2024-06-15T10:30:00Z",
  "updated_at": "2025-01-15T14:22:00Z"
}
```

### Balance Invariant

The following relationship should hold:

```
balance_cents = lifetime_purchased_cents 
              + lifetime_granted_cents 
              - lifetime_used_cents
              + adjustments (refunds, bonuses)
```

### Operations

```rust
// Create new account with zero balance
let account = Account::new(user_id);

// Check if user can afford a deduction
account.has_sufficient_credits(100) // true if balance >= 100

// Get current plan (Free if no subscription)
account.current_plan() // Plan::Free | Plan::Standard | Plan::Pro | Plan::Enterprise

// Check subscription status
account.has_active_subscription() // true if subscription exists and is Active
```

## Subscription

A subscription to a billing plan with recurring credit grants.

### Structure

```rust
pub struct Subscription {
    /// The subscription plan
    pub plan: Plan,
    
    /// Current status of the subscription
    pub status: SubscriptionStatus,
    
    /// Start of the current billing period
    pub current_period_start: DateTime<Utc>,
    
    /// End of the current billing period
    pub current_period_end: DateTime<Utc>,
    
    /// Lago subscription ID
    pub lago_subscription_id: String,
    
    /// When the subscription was created
    pub created_at: DateTime<Utc>,
}
```

## Subscription Status

```rust
pub enum SubscriptionStatus {
    Active,     // Subscription is active
    Cancelled,  // Cancelled but active until period end
    PastDue,    // Payment failed
}
```

### State Machine

```
                                    ┌───────────────┐
                                    │               │
                  ┌─────────────────▶    Active     │◀──────────────────┐
                  │                 │               │                   │
                  │                 └───────┬───────┘                   │
                  │                         │                           │
                  │            ┌────────────┼────────────┐              │
                  │            │            │            │              │
                  │            ▼            │            ▼              │
             payment      ┌─────────┐       │      ┌───────────┐   payment
             succeeds     │         │       │      │           │   succeeds
                  │       │ PastDue │       │      │ Cancelled │        │
                  │       │         │       │      │           │        │
                  │       └────┬────┘       │      └─────┬─────┘        │
                  │            │            │            │              │
                  │            │    user    │     period │              │
                  └────────────┘  cancels   │       ends │              │
                                            │            │              │
                                            ▼            ▼              │
                                      ┌─────────────────────┐           │
                                      │                     │           │
                                      │   (No Subscription) │           │
                                      │                     │    user   │
                                      └─────────────────────┘ subscribes
                                                                        │
                                                ┌───────────────────────┘
                                                │
                                                │
```

### Transitions

| From       | Event              | To         | Action                           |
|------------|--------------------|------------|----------------------------------|
| (none)     | User subscribes    | Active     | Create subscription, grant credits |
| Active     | User cancels       | Cancelled  | Mark cancelled, keep until period end |
| Active     | Payment fails      | PastDue    | Notify user, retry payment       |
| Cancelled  | Period ends        | (none)     | Remove subscription              |
| Cancelled  | User resubscribes  | Active     | Reset to active                  |
| PastDue    | Payment succeeds   | Active     | Resume service                   |
| PastDue    | Grace period ends  | (none)     | Remove subscription              |

## Plan

Available billing plans with pricing and benefits.

### Definition

```rust
pub enum Plan {
    Free,       // $0/month, pay-as-you-go only
    Standard,   // $20/month, 2500 credits/month
    Pro,        // $50/month, 6000 credits/month
    Enterprise, // Custom pricing
}
```

### Plan Comparison

| Plan       | Monthly Price | Monthly Credits | Purchase Discount |
|------------|---------------|-----------------|-------------------|
| Free       | $0            | 0               | 0%                |
| Standard   | $20           | 2,500           | 10%               |
| Pro        | $50           | 6,000           | 20%               |
| Enterprise | Custom        | Custom          | Custom            |

### Plan Methods

```rust
impl Plan {
    /// Monthly credit allowance
    pub const fn monthly_credits(&self) -> i64 {
        match self {
            Plan::Standard => 2500,
            Plan::Pro => 6000,
            Plan::Free | Plan::Enterprise => 0,
        }
    }
    
    /// Discount percentage for one-time purchases
    pub const fn purchase_discount_percent(&self) -> u8 {
        match self {
            Plan::Standard => 10,
            Plan::Pro => 20,
            Plan::Free | Plan::Enterprise => 0,
        }
    }
    
    /// Monthly price in cents
    pub const fn monthly_price_cents(&self) -> i64 {
        match self {
            Plan::Standard => 2000,  // $20
            Plan::Pro => 5000,       // $50
            Plan::Free | Plan::Enterprise => 0,
        }
    }
}
```

### Subscription Credit Grant Flow

```
┌──────────────────────────────────────────────────────────────────┐
│                    Monthly Billing Cycle                         │
└──────────────────────────────────────────────────────────────────┘

  Period Start                                          Period End
       │                                                     │
       ▼                                                     ▼
       ┌─────────────────────────────────────────────────────┐
       │                                                     │
       │  1. Charge subscription fee (via Stripe)            │
       │  2. Grant monthly credits to balance                │
       │  3. Create SubscriptionGrant transaction            │
       │  4. Update current_period_start/end                 │
       │                                                     │
       └─────────────────────────────────────────────────────┘
```

### Monthly Allowance: Exactly Once per Billing Period

Two paths grant the `monthly_allowance` ledger entry:

- **`invoice.paid`** (Stripe webhook) is the main path. `subscription_create`
  and `subscription_cycle` invoices grant the plan allowance for the period
  the invoice pays for. `subscription_update` invoices grant a prorated top-up.
- **The lazy backstop** (`try_monthly_allowance`) runs on balance checks. It
  grants once 30 days have passed since `last_monthly_grant_at`, unless the
  stored billing period is still open and has already received an allowance.
  It also covers free (Mortal) accounts and a renewal whose webhook never
  arrived.

The backstop can fire in the gap between a renewal and its `invoice.paid`,
which is usually about an hour. Before this fix, `invoice.paid` then granted
the full allowance again.

**Decision:** `invoice.paid` deducts what the invoice's period has already
received. The backstop stays.

- The period start comes from the plan line's `period.start`. When that is
  missing, `invoice.period_end` is used, which equals the new period's start.
- A full invoice grants `max(plan_credits - granted_since_period_start, 0)`.
  If the backstop got there first, the invoice grants nothing. If the plan
  went up at renewal, the invoice grants the difference.
- On PostgreSQL both paths lock the account row (`SELECT … FOR UPDATE`) before
  they read the period's grants. Each checks and grants in one transaction:
  the webhook event claim, the ledger entry and the `last_monthly_grant_at`
  stamp commit together. Notifications go out only after the commit.
  Concurrent backstop runs and webhook deliveries therefore run one at a time.
  Each sees what the others committed.
- Duplicate deliveries of an event are dropped by the event-ID claim. A
  different event for the same period finds the allowance already granted.

The rejected alternative was to stop the backstop for active subscriptions.
That would remove the cover for a lost renewal. It would also still
double-grant past-due subscriptions that renew late.

Known limits:

- A backstop that fires during a renewal uses the stored plan. A downgrade at
  renewal can therefore receive the old, higher allowance for that one period,
  never more than once.
- The optional local RocksDB store has no transactions, so these concurrency
  guarantees do not apply to it.

### Account Writes Never Carry a Balance

The account row is written in two ways, and only these two:

- **Money** (`balance_cents`, `lifetime_purchased_cents`, `lifetime_granted_cents`,
  `lifetime_used_cents`) changes only through atomic increments of the stored
  value: `add_credits` (`SET balance_cents = balance_cents + $n`),
  `process_usage` (locks the row, checks the balance, then decrements) and the
  deprecated `update_balance`. Each also writes its ledger entry in the same
  transaction.
- **Everything else** changes through `Store::update_account(user_id, &AccountPatch)`
  (`conn::update_account` on a caller's transaction). An `AccountPatch` names
  only the fields being edited: subscription, auto-refill, Lago and Stripe
  customer IDs, ZERO Pro flag, referrer, and the signup/daily/monthly grant
  stamps. It has no money fields, so it cannot write them. The PostgreSQL
  statement is one `UPDATE … SET field = COALESCE($n, field) … RETURNING *`.

New accounts are inserted with `Store::create_account`, which is
`INSERT … ON CONFLICT (user_id) DO NOTHING` and returns whether it inserted.
It never touches an existing row. `Store::get_or_create_account` combines the
two for auto-create paths.

**Decision:** the old `put_account`, which upserted the whole row from a copy
read without a lock, is removed from the `Store` trait and from
`postgres::conn`. That copy could be older than a webhook grant, a usage
charge or a refill that committed while the caller waited (on Stripe, or on
the webhook's row lock). The full-row write then restored the old balance and
totals. Removing it, rather than guarding each caller, means no new caller can
bring the bug back.

How each caller writes now:

| Path | Write |
|------|-------|
| Auto-refill settings | `update_account` with `auto_refill` only |
| Subscription setup (`subscribe_zero_pro`, after Stripe) | `create_account` if absent, then `update_account` with `stripe_customer_id` |
| `POST /v1/accounts` (after Stripe/Lago) | `create_account`; if another request created the row meanwhile, `update_account` with the new integration IDs |
| Auto-create (`/accounts/me`, usage, referral, Lago) | `get_or_create_account` |
| Signup grant | locked ledger transaction: lock (create if absent), check `signup_grant_at`, `add_credits`, patch `signup_grant_at` / `is_zero_pro` / `referred_by`, commit, then broadcast |
| Daily grant | locked ledger transaction: lock, check `last_daily_grant_at`, `add_credits`, patch the stamp, commit, then broadcast |
| Monthly backstop and `invoice.paid` | unchanged flow; the `last_monthly_grant_at` stamp is a patch |
| Stripe subscription webhooks | locked `get_or_create_account`, then patch subscription and customer ID |

The signup and daily grants now follow the same pattern as the monthly
backstop: the check, the credit and the stamp commit together under the
account row lock, so concurrent calls grant once, and the broadcast goes out
only after the commit. The webhook guarantees are unchanged: the event claim,
the grant and the stamps commit in one transaction, and notifications are
published after the commit. Each billing period still receives its monthly
allowance exactly once.

The RocksDB store applies patches and inserts under its existing balance
mutex, so within one process they are serialized with every balance change.

`crates/z-billing-service/tests/account_write_races.rs` covers each path on
PostgreSQL: a real grant or usage charge holds the row lock uncommitted while
the path runs until it blocks; after the competitor commits, the stored balance
and lifetime totals must equal the seed plus the ledger. The tests are
`#[ignore]` and need `DATABASE_URL` pointing at a disposable server.

## AutoRefill

Automatic credit purchases when balance drops below a threshold.

### Structure

```rust
pub struct AutoRefill {
    /// Whether auto-refill is enabled
    pub enabled: bool,
    
    /// Trigger refill when balance drops below this amount (in cents)
    pub trigger_below_cents: i64,
    
    /// Amount to refill (in cents)
    pub refill_amount_cents: i64,
}
```

### Default Values

```rust
impl Default for AutoRefill {
    fn default() -> Self {
        Self {
            enabled: false,
            trigger_below_cents: 500,   // $5
            refill_amount_cents: 2500,  // $25
        }
    }
}
```

### Auto-Refill Flow

```
┌─────────────┐    balance drops     ┌──────────────────┐
│             │    below threshold   │                  │
│  Usage      │─────────────────────▶│  Check AutoRefill│
│  Deduction  │                      │  Configuration   │
│             │                      │                  │
└─────────────┘                      └────────┬─────────┘
                                              │
                                              │ if enabled
                                              ▼
                                     ┌──────────────────┐
                                     │                  │
                                     │  Charge Stripe   │
                                     │  (saved card)    │
                                     │                  │
                                     └────────┬─────────┘
                                              │
                                              │ on success
                                              ▼
                                     ┌──────────────────┐
                                     │                  │
                                     │  Add Credits     │
                                     │  + Transaction   │
                                     │  (AutoRefill)    │
                                     │                  │
                                     └──────────────────┘
```

### Trigger Condition

```rust
fn should_trigger_auto_refill(account: &Account) -> bool {
    account.auto_refill
        .as_ref()
        .is_some_and(|ar| ar.enabled && account.balance_cents < ar.trigger_below_cents)
}
```

## Integration IDs

Accounts store external service identifiers for integration:

| Field                 | Service | Purpose                          |
|-----------------------|---------|----------------------------------|
| `lago_customer_id`    | Lago    | Usage reporting, subscriptions   |
| `stripe_customer_id`  | Stripe  | Payment processing, checkout     |

These IDs are created lazily when the user first interacts with each service.
