---
name: 'Login rate limits (REV91 #7)'
overview: Postgres-backed per-email and per-account login attempt limits with exponential backoff, failed-login recording, and per-IP fixed-window limits on anonymous row-writing endpoints, all shared across serverless instances via the existing storage (zid_kv) with atomic compare-and-swap.
created_at: 2026-12-09T03:19:39Z
author: a9aad66a5f3932340f7d61737b99a9f6fd1a15dda4cf0b335d38ed7121794614
model: claude/claude-opus-5-5
machine: aura-rus751-a9aa
todos:
- id: storage-cf
  content: Add CF_LOGIN_ATTEMPTS and CF_IP_RATE_LIMITS hashed column families
  status: pending
- id: policy-limiters
  content: 'zid-policy: login_limits.rs (backoff) and ip_limits.rs (fixed window) with CAS loop, cleanup and unit tests'
  status: pending
- id: methods-wiring
  content: 'zid-methods: gate email_login_init, reset on success, record failures, decoy for locked accounts, reset on password reset, cleanup stats'
  status: pending
- id: server-wiring
  content: 'zid-server: RetryLater ApiError with Retry-After, IP limit route_layer middleware, cron response field'
  status: pending
- id: integration-tests
  content: Postgres integration tests for lockout, backoff, reset, enumeration safety and IP limits
  status: pending
- id: checks-ship
  content: fmt, clippy -D warnings, tests, prove-local.sh, changelog, ship
  status: pending
---

# Login rate limits (REV91 #7)

Postgres-backed per-email and per-account login attempt limits with exponential backoff, failed-login recording, and per-IP fixed-window limits on anonymous row-writing endpoints, all shared across serverless instances via the existing storage (zid_kv) with atomic compare-and-swap.

## Todos

- [ ] Add CF_LOGIN_ATTEMPTS and CF_IP_RATE_LIMITS hashed column families
- [ ] zid-policy: login_limits.rs (backoff) and ip_limits.rs (fixed window) with CAS loop, cleanup and unit tests
- [ ] zid-methods: gate email_login_init, reset on success, record failures, decoy for locked accounts, reset on password reset, cleanup stats
- [ ] zid-server: RetryLater ApiError with Retry-After, IP limit route_layer middleware, cron response field
- [ ] Postgres integration tests for lockout, backoff, reset, enumeration safety and IP limits
- [ ] fmt, clippy -D warnings, tests, prove-local.sh, changelog, ship

<!-- end of generated header: edit below -->

## Why the storage layer

The server runs as serverless functions, so counters must live in the shared database. The `Storage` trait already offers atomic `put_if_absent` and `compare_and_swap` (Postgres does them in one statement), so the counters are rows in `zid_kv` updated with a CAS loop. Two new hashed-key column families keep emails and IPs out of plaintext keys: `login_attempts` and `ip_rate_limits`. No SQL migration is needed.

## Login attempts (zid-policy `login_limits.rs`)

OPAQUE lets a client check a password guess from the `login/email/init` response alone, so every init is one guess. The limiter therefore counts inits and a successful finish resets the counters.

- Per email (any address, existing or not): 5 free attempts, then a lock of 30 s doubling per further attempt, capped at 15 min. Over the limit, init answers 429 `RATE_LIMITED` with `Retry-After`, the same for unknown addresses.
- Per account (identity): 10 free attempts, same schedule. It is enforced silently: a locked account gets a decoy OPAQUE response (as for an unknown address), so the answer never reveals that the account exists. For a single-email account the email lock is always the longer one.
- An address with no account also updates a decoy key so both cases cost the same storage writes.
- Counters forget after 24 h without attempts; the cron cleanup removes such rows.
- Success at finish (login and change-password) and a completed password reset clear both counters. Failure at finish is recorded: `warn` log with email hash, IP and identity, and `PolicyEngine::record_attempt(identity, Login, false)` for the reputation record.

## Per-IP limits on anonymous writers (zid-policy `ip_limits.rs`, zid-server middleware)

A `route_layer` middleware reads `MatchedPath` and applies a fixed-window counter per (endpoint class, client IP), stored in `ip_rate_limits`:

| Class | Routes | Limit |
|---|---|---|
| email login | `POST /v1/auth/login/email/init` | 20 / 5 min |
| oauth initiate | `GET /v1/auth/oauth/:provider`, `POST /v1/identity/oauth/:provider` | 20 / 5 min |
| machine challenge | `GET /v1/auth/challenge` | 60 / 5 min |
| wallet nonce | `POST /v1/auth/wallet/nonce`, `POST /v1/identity/wallet/challenge` | 20 / 5 min |
| email sending | `POST /v1/auth/email/verify/resend`, `POST /v1/auth/password/reset/request` | 5 / hour |

Over the limit: 429 with `Retry-After`. The existing in-memory per-IP limit stays as a first line for long-lived processes.

## Decisions

- No new env vars; limits are constants in code (a later change can expose them).
- Storage errors in the limiters fail closed (500 for IP limits, error for login), never open.
- CAS contention beyond a few retries is treated as limited (429).

## Tests

- Unit: backoff schedule, lock/unlock, idle reset, window rollover (pure functions with fixed clocks).
- Postgres integration: lockout after 5 inits with 429 for both existing and unknown emails (identical body), backoff growth, reset after success, silent account lock, per-IP 429 on the listed routes, cleanup of expired rows.
