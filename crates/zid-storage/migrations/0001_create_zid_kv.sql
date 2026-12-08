-- Every zid record, keyed by (column family, key).
-- `value` is always an XChaCha20-Poly1305 envelope (see zid-storage docs);
-- `key` is the bincode key, or an HMAC-SHA256 of it for hashed families.
-- Bytea compares bytewise, so prefix scans are index range scans.
CREATE TABLE IF NOT EXISTS zid_kv (
    cf         TEXT        NOT NULL,
    key        BYTEA       NOT NULL,
    value      BYTEA       NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (cf, key)
);
