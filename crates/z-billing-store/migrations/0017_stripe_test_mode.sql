-- Stripe test mode for the operator console (docs/operator-stripe-modes.md).
-- Records from the optional separate Stripe test account live only here,
-- tagged with Stripe's `livemode`, which must be false. Live billing tables
-- (accounts, credit_transactions, processed_webhooks, compat_*) never hold
-- test-mode data, and no live code or report reads these tables.
CREATE TABLE stripe_test_events (
    event_id TEXT PRIMARY KEY CHECK (event_id <> ''),
    livemode BOOLEAN NOT NULL DEFAULT false CHECK (NOT livemode),
    event_type TEXT NOT NULL CHECK (event_type <> ''),
    zero_user_id TEXT,
    stripe_customer_id TEXT,
    object_type TEXT,
    object_id TEXT,
    amount_cents BIGINT,
    currency TEXT,
    stripe_created_at TIMESTAMPTZ,
    received_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX stripe_test_events_user ON stripe_test_events (zero_user_id, received_at DESC);
CREATE INDEX stripe_test_events_customer ON stripe_test_events (stripe_customer_id, received_at DESC);

-- The test account's customer for each holder. Never copied to accounts.
CREATE TABLE stripe_test_customers (
    zero_user_id TEXT PRIMARY KEY CHECK (zero_user_id <> ''),
    stripe_customer_id TEXT NOT NULL CHECK (stripe_customer_id <> ''),
    livemode BOOLEAN NOT NULL DEFAULT false CHECK (NOT livemode),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
