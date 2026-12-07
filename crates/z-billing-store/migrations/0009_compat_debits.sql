CREATE TABLE compat_debits (
    transaction_id UUID PRIMARY KEY,
    owner_id TEXT NOT NULL CHECK (owner_id <> ''),
    amount BIGINT NOT NULL CHECK (amount BETWEEN 1 AND 100000000),
    reason TEXT NOT NULL CHECK (reason <> ''),
    reference_id TEXT,
    metadata JSONB CHECK (jsonb_typeof(metadata) = 'object'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (owner_id, reference_id)
);

CREATE TRIGGER compat_debits_immutable BEFORE UPDATE OR DELETE OR TRUNCATE
    ON compat_debits FOR EACH STATEMENT EXECUTE FUNCTION compat_reject_credit_mutation();
