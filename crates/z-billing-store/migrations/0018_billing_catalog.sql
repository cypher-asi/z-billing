-- Billing catalog: projects, products and product types (docs/billing-catalog.md).
--
-- Additive only. This migration creates new tables and seeds them; it does not
-- alter, rewrite, lock or add triggers to any existing table, and nothing that
-- existed before reads these tables. Existing billing records are tied to
-- products through billing_product_links, keyed by the discriminator each
-- record already carries (a plan name, a transaction type, an order product).

-- Product types are rows, not a Postgres enum or CHECK list: a new type is one
-- INSERT (or the operator endpoint), never a schema change.
CREATE TABLE billing_product_types (
    key TEXT PRIMARY KEY CHECK (key ~ '^[a-z][a-z0-9_]{0,63}$'),
    name TEXT NOT NULL CHECK (name <> ''),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE billing_projects (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    slug TEXT NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND length(slug) <= 64),
    name TEXT NOT NULL CHECK (name <> ''),
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'archived')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Product slugs are unique across projects, so a product is addressed by its
-- slug alone.
CREATE TABLE billing_products (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id UUID NOT NULL REFERENCES billing_projects(id),
    slug TEXT NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND length(slug) <= 64),
    name TEXT NOT NULL CHECK (name <> ''),
    product_type TEXT NOT NULL REFERENCES billing_product_types(key),
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'archived')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX billing_products_project ON billing_products (project_id, slug);

-- One record kind and discriminator value belongs to at most one product.
-- `source` names where the record lives and `key` the value that selects it;
-- see docs/billing-catalog.md for the full table. Adding a source needs code
-- that reads it, so the list is a CHECK.
CREATE TABLE billing_product_links (
    source TEXT NOT NULL CHECK (source IN (
        'stripe_price_env',          -- key: env var name, e.g. STRIPE_PRICE_PRO
        'stripe_price',              -- key: Stripe price id, e.g. price_123
        'native_subscription_plan',  -- key: accounts.subscription->>'plan'
        'native_credit_transaction', -- key: credit_transactions.transaction_type
        'compat_subscription_type',  -- key: compat_subscriptions.type
        'compat_credit_checkout',    -- key: 'all'
        'compat_order_product',      -- key: compat_orders.product
        'wilder_autobuy'             -- key: 'all'
    )),
    key TEXT NOT NULL CHECK (key <> '' AND length(key) <= 255),
    product_id UUID NOT NULL REFERENCES billing_products(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (source, key)
);
CREATE INDEX billing_product_links_product ON billing_product_links (product_id);

-- Seeds. ON CONFLICT keeps the migration safe on a database where an operator
-- already created any of these rows by hand.
INSERT INTO billing_product_types (key, name) VALUES
    ('one_time', 'One-time purchase'),
    ('subscription', 'Subscription'),
    ('auto_buy', 'Auto-buy')
ON CONFLICT (key) DO NOTHING;

INSERT INTO billing_projects (slug, name) VALUES
    ('zero', 'ZERO'),
    ('wilder-world', 'Wilder World')
ON CONFLICT (slug) DO NOTHING;

INSERT INTO billing_products (project_id, slug, name, product_type)
SELECT p.id, v.slug, v.name, v.product_type
FROM (VALUES
    ('zero', 'zero-pro', 'ZERO Pro', 'subscription'),
    ('zero', 'zero-credits', 'ZERO Credits', 'one_time'),
    ('wilder-world', 'wilder-packs', 'Wilder Packs', 'one_time'),
    ('wilder-world', 'wilder-packs-autobuy', 'Wilder Packs Auto-buy', 'auto_buy')
) AS v (project, slug, name, product_type)
JOIN billing_projects p ON p.slug = v.project
ON CONFLICT (slug) DO NOTHING;

INSERT INTO billing_product_links (source, key, product_id)
SELECT v.source, v.key, p.id
FROM (VALUES
    ('stripe_price_env', 'STRIPE_PRICE_PRO', 'zero-pro'),
    ('native_subscription_plan', 'pro', 'zero-pro'),
    ('native_subscription_plan', 'standard', 'zero-pro'),
    ('compat_subscription_type', 'ZERO', 'zero-pro'),
    ('native_credit_transaction', 'purchase', 'zero-credits'),
    ('native_credit_transaction', 'auto_refill', 'zero-credits'),
    ('compat_credit_checkout', 'all', 'zero-credits'),
    ('compat_order_product', 'pack', 'wilder-packs'),
    ('wilder_autobuy', 'all', 'wilder-packs-autobuy')
) AS v (source, key, product)
JOIN billing_products p ON p.slug = v.product
ON CONFLICT (source, key) DO NOTHING;
