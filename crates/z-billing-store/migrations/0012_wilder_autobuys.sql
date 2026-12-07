-- A WILD-only billing user need not have a Stripe customer.
ALTER TABLE compat_customers ALTER COLUMN stripe_customer_id DROP NOT NULL;

CREATE TABLE wilder_packs_autobuys (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    zero_user_id text NOT NULL CHECK (zero_user_id <> ''),
    wallet_address text NOT NULL,
    payment_type text NOT NULL CHECK (payment_type IN ('card','wild')),
    email text,
    stripe_customer_id text,
    payment_method_id text,
    budget_usd_cents bigint CHECK (budget_usd_cents >= 100),
    packs_per_period integer CHECK (packs_per_period BETWEEN 1 AND 10),
    CHECK (CASE WHEN payment_type = 'card' THEN
        email IS NOT NULL AND stripe_customer_id IS NOT NULL AND payment_method_id IS NOT NULL AND budget_usd_cents IS NOT NULL AND packs_per_period IS NULL
        ELSE email IS NULL AND stripe_customer_id IS NULL AND payment_method_id IS NULL AND budget_usd_cents IS NULL AND packs_per_period IS NOT NULL END),
    frequency text NOT NULL CHECK (frequency IN ('daily','weekly','monthly')),
    status text NOT NULL DEFAULT 'active' CHECK (status IN ('active','paused','failed','cancelled')),
    next_run_at timestamptz NOT NULL,
    last_run_at timestamptz,
    total_packs_purchased bigint NOT NULL DEFAULT 0,
    total_usd_spent_cents bigint NOT NULL DEFAULT 0,
    consecutive_failures integer NOT NULL DEFAULT 0,
    retry_count integer NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    paused_at timestamptz,
    cancelled_at timestamptz
);
CREATE UNIQUE INDEX wilder_autobuy_one_live_owner ON wilder_packs_autobuys(zero_user_id) WHERE status IN ('active','paused');
CREATE INDEX wilder_autobuy_due ON wilder_packs_autobuys(next_run_at) WHERE status = 'active';

CREATE TABLE wilder_packs_autobuy_runs (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    autobuy_id uuid NOT NULL REFERENCES wilder_packs_autobuys(id),
    status text NOT NULL,
    wild_price_usd text,
    packs_requested integer,
    packs_purchased integer,
    amount_charged_cents bigint,
    stripe_payment_intent_id text,
    blockchain_tx_hash text,
    error_code text,
    error_message text,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX wilder_autobuy_history ON wilder_packs_autobuy_runs(autobuy_id,created_at DESC,id DESC);
