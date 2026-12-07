-- Append the defaulted column so legacy two-value INSERTs remain valid.
ALTER TABLE compat_customers
    ADD COLUMN billing_id UUID NOT NULL DEFAULT gen_random_uuid() UNIQUE;

CREATE TABLE compat_orders (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id UUID NOT NULL REFERENCES compat_customers(billing_id),
    product TEXT NOT NULL CHECK (product IN ('vehicle', 'pack', 'store')),
    stripe_payment_intent_id TEXT NOT NULL UNIQUE CHECK (stripe_payment_intent_id <> ''),
    amount_cents BIGINT NOT NULL CHECK (amount_cents >= 0),
    wallet_address TEXT NOT NULL CHECK (wallet_address <> ''),
    status TEXT NOT NULL CHECK (status IN ('paid', 'undelivered', 'delivered', 'refund_failed', 'refunded')),
    transaction_hash TEXT,
    details JSONB CHECK (jsonb_typeof(details) = 'object'),
    error_code VARCHAR(50),
    error_message TEXT,
    delivered_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX compat_orders_user_created ON compat_orders(user_id, created_at DESC, id DESC);
CREATE INDEX compat_orders_wallet_created ON compat_orders(wallet_address, created_at DESC, id DESC);
CREATE INDEX compat_orders_status_created ON compat_orders(status, created_at DESC, id DESC);
