-- Each hosted checkout has an immutable local quote. A Stripe event is proof
-- of payment, never the source of the credit quantity or beneficiary.
CREATE TABLE compat_credit_checkouts (
    session_id TEXT PRIMARY KEY CHECK (session_id <> ''),
    owner_id TEXT NOT NULL CHECK (owner_id <> ''),
    credit_units BIGINT NOT NULL CHECK (credit_units > 0),
    amount_minor BIGINT NOT NULL CHECK (amount_minor > 0),
    currency TEXT NOT NULL CHECK (currency ~ '^[a-z]{3}$'),
    UNIQUE (session_id, owner_id, credit_units)
);

-- The fulfillment record IS the credit: there is no second mutable balance
-- or processed flag that could get out of sync with the ledger.
CREATE TABLE compat_credit_ledger (
    entry_id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner_id TEXT NOT NULL CHECK (owner_id <> ''),
    credit_units BIGINT NOT NULL CHECK (credit_units <> 0),
    session_id TEXT UNIQUE,
    payment_intent TEXT UNIQUE CHECK (payment_intent <> ''),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK ((session_id IS NULL) = (payment_intent IS NULL)),
    FOREIGN KEY (session_id, owner_id, credit_units)
        REFERENCES compat_credit_checkouts (session_id, owner_id, credit_units)
);
CREATE INDEX compat_credit_ledger_owner_entries ON compat_credit_ledger (owner_id, entry_id DESC);

CREATE FUNCTION compat_reject_credit_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'credit records are append-only';
END;
$$;
CREATE TRIGGER compat_credit_ledger_immutable BEFORE UPDATE OR DELETE OR TRUNCATE
    ON compat_credit_ledger FOR EACH STATEMENT EXECUTE FUNCTION compat_reject_credit_mutation();
CREATE TRIGGER compat_credit_checkout_immutable BEFORE UPDATE OR DELETE OR TRUNCATE
    ON compat_credit_checkouts FOR EACH STATEMENT EXECUTE FUNCTION compat_reject_credit_mutation();
