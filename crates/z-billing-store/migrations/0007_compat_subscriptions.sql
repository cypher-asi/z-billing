CREATE TABLE compat_subscriptions (
    zero_user_id TEXT NOT NULL REFERENCES compat_customers(zero_user_id),
    type TEXT NOT NULL CHECK (type IN ('ZERO','WILDER')),
    status TEXT,
    stripe_subscription_id TEXT UNIQUE,
    subscribed_at TIMESTAMPTZ,
    first_subscribed_at TIMESTAMPTZ,
    current_period_end TIMESTAMPTZ,
    cancelled_at TIMESTAMPTZ,
    latest_payment_intent_id TEXT,
    -- Commit the create operation before contacting Stripe, even if the worker dies.
    operation_id UUID NOT NULL DEFAULT gen_random_uuid(),
    operation_started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    cancel_completed BOOLEAN NOT NULL DEFAULT false,
    PRIMARY KEY (zero_user_id, type)
);
