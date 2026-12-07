-- Legacy ZERO identities are strings, not necessarily native account UUIDs.
-- Never join identities using an email address supplied by the caller.
CREATE TABLE compat_customers (
    zero_user_id TEXT PRIMARY KEY CHECK (zero_user_id <> ''),
    stripe_customer_id TEXT NOT NULL UNIQUE CHECK (stripe_customer_id <> '')
);
