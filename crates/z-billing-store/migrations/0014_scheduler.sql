-- A claim is a durable fence, not an expiring lease. After a crash an operator
-- must reconcile the external effect before completing the claim.
CREATE TABLE wilder_autobuy_scheduler_claims (
    idempotency_key text PRIMARY KEY,
    autobuy_id uuid NOT NULL REFERENCES wilder_packs_autobuys(id),
    advanced_run_at timestamptz NOT NULL,
    claimed_at timestamptz NOT NULL DEFAULT now(),
    completed_at timestamptz
);
CREATE UNIQUE INDEX wilder_autobuy_one_inflight
    ON wilder_autobuy_scheduler_claims(autobuy_id) WHERE completed_at IS NULL;
