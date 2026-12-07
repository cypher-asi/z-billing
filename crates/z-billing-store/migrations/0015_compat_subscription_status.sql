ALTER TABLE compat_subscriptions
    ADD COLUMN id UUID NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    ADD COLUMN created_at TIMESTAMPTZ,
    ADD COLUMN updated_at TIMESTAMPTZ;

-- Legacy rows have no audit clock. Approximate creation from first/current
-- subscription start, falling back to the stored operation start. Approximate
-- the last write from the latest known event (not a future period end).
UPDATE compat_subscriptions SET
    created_at = coalesce(first_subscribed_at, subscribed_at, operation_started_at),
    updated_at = greatest(first_subscribed_at, subscribed_at, cancelled_at, operation_started_at);

ALTER TABLE compat_subscriptions
    ALTER COLUMN created_at SET NOT NULL,
    ALTER COLUMN created_at SET DEFAULT now(),
    ALTER COLUMN updated_at SET NOT NULL,
    ALTER COLUMN updated_at SET DEFAULT now();

CREATE FUNCTION compat_subscription_touch() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.updated_at := clock_timestamp();
    RETURN NEW;
END;
$$;

CREATE TRIGGER compat_subscription_updated BEFORE UPDATE ON compat_subscriptions
    FOR EACH ROW EXECUTE FUNCTION compat_subscription_touch();
