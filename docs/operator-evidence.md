# Operator evidence: what each check establishes

Four levels of evidence, weakest first. Name the level when reporting a result.

| Level | Meaning |
|---|---|
| **Fixture simulation** | In-memory state in `operator-app/` changed as designed. No zpay code, store or provider involved. |
| **Handler fixture** | The real Rust handlers ran in-process against an in-memory store. Proves handler logic, not durability or provider behavior. |
| **Persistence** | The real handlers ran against a disposable PostgreSQL (`#[ignore]` tests, CI `postgres-tests`). Proves storage semantics. |
| **Provider proof** | A real provider event or settlement, correlated with zpay records. None of the tests below provide this. |

## Native and operator workflows

| Workflow | Evidence | Level |
|---|---|---|
| Account, balance, transactions | `tests/accounts.rs`, `tests/credits.rs` (`get_balance_success`, `list_transactions_with_pagination`) | Handler fixture |
| Grant, quote, debit, replay | `tests/console_workflows.rs::native_grant_quote_debit_replay_workflow`: 100-cent grant, quote leaves ledger unchanged, 3-cent debit, replay 409, balance 97 with entries +100 and −3 | Handler fixture |
| Usage metering | `tests/usage.rs` (`report_usage_duplicate_event_fails`, `report_usage_insufficient_credits_fails`) | Handler fixture |
| Concurrent writes | `tests/account_write_races.rs` | Handler fixture |
| Sandbox billing check | `tests/operator_check.rs::operator_check_route_contracts` (operator check 401/403/503, exact-origin guard, missing/`null`/foreign Origin 403); `operator-app/e2e/test_sandbox_browser.py` (Chromium clicks) | Handler fixture + browser |
| Live console gating | `tests/operator_console.rs` (`every_console_route_requires_an_operator`, `action_bodies_are_strict`, `bearer_sign_in_sets_the_console_cookie_only_for_operators`): 401/403/503 on every route, against a stand-in zauth | Handler fixture |
| Live/test separation | `tests/operator_console.rs` (`live_actions_never_use_test_keys_or_missing_settings`, `live_actions_open_stripe_hosted_pages_for_the_operators_account`), `src/stripe/client/live.rs` unit tests: test keys refused before any request, test-mode objects from Stripe refused, against a stand-in Stripe | Handler fixture (no provider proof) |
| Holder identity | `src/console_identity.rs` unit tests | Fixture simulation (offline verifier) |
| Console workflows | `operator-app/fixture-server.mjs`, `*-scenarios.test.mjs`, `e2e/test_browser.py` | Fixture simulation |

## Compatibility and internal operations

| Workflow | Evidence | Level |
|---|---|---|
| Auth boundaries, CORS, scheduler gate, reports | `tests/payments_compat.rs` (`scheduler_requires_dedicated_internal_identity`, `wildcard_cors_does_not_authorize_credentialed_reads_or_cross_origin_cookie_mutations`, `report_rejects_usage_key_before_reading_any_events`) | Handler fixture |
| Compat debit ownership | `src/compat` unit tests (`internal_debit_requires_a_nonempty_owner`, `debit_owner` checks) | Handler fixture |
| Payment methods, autobuys, orders | `operator-app/operations-scenarios.test.mjs` | Fixture simulation |

## Callbacks, streams and outbound calls

| Flow | Evidence | Level |
|---|---|---|
| Stripe webhook signatures | `src/stripe/client.rs` unit tests (`webhook_verifies_raw_body_and_rotated_signatures`, `webhook_timestamp_window_is_inclusive_in_both_directions`) | Handler fixture |
| Stripe event idempotency | `tests/stripe_native_webhooks.rs` (`checkout_deduplicates_event_and_session`, `invoice_paid_grants_credits_exactly_once`), `tests/concurrent_stripe_webhook.rs`, `tests/monthly_allowance_renewal.rs` | Persistence (`#[ignore]`, PostgreSQL) |
| Lago webhooks | `handlers/webhooks.rs::lago_webhook`; `tests/lago_integration.rs` needs a live Lago and is not run here | Not run |
| Balance stream (`/ws/balance`) | Catalog protocol entry only | Not tested here |
| zOS entitlement callback | `src/compat/stripe_events.rs::failed_zos_notifications_do_not_roll_back_event`; native `sync_pro_status_to_zos` is a best-effort async task | Handler fixture |

**Receipt, commit and delivery are three different facts.** A 2xx webhook
response means zpay received the event. A matching ledger or plan change means
zpay committed it. Neither means zOS received the entitlement change: the
native callback is fire-and-forget, and the compat path can commit after a
notification fails. Only an independent zOS readback for the same holder and
change confirms delivery. Before enabling any new callback integration, the
destination must be a trusted HTTPS origin, and credential-bearing requests
must not follow redirects.

## Not established anywhere in this repository

Provider settlement, production authorization, the zero sign in session at the
billing origin, and a live payment. `tests/live_api.rs` and
`tests/stripe_integration.rs` target live services and were not run.
