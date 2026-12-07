-- Extend the append-only quote in place; do not rewrite old receipts or
-- infer a Stripe customer for purchases created before customer binding.
ALTER TABLE compat_credit_checkouts
    ADD COLUMN purchase_id UUID NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    ADD COLUMN tier_id TEXT NOT NULL DEFAULT 'legacy' CHECK (tier_id <> ''),
    ADD COLUMN stripe_customer_id TEXT CHECK (stripe_customer_id <> ''),
    ADD COLUMN created_at TIMESTAMPTZ NOT NULL DEFAULT now();

CREATE INDEX compat_credit_checkouts_owner ON compat_credit_checkouts (owner_id);
