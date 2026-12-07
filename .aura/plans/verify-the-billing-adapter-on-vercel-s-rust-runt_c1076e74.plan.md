---
name: Verify the billing adapter on Vercel’s Rust runtime
overview: Add a Vercel function that forwards requests to the existing billing router and verify its build, routing and Stripe signature handling locally. Keep deployment, account credentials and cloud configuration out of the verification path.
created_at: 2026-12-07T16:51:12Z
author: 146770b6ad01519526db9366f95441e4624c45e8409fe92b03c3302a3fc3c291
machine: local
todos:
- id: adapter
  content: Implement the billing function entrypoint, routing and deployment guards.
  status: completed
- id: integration
  content: Exercise signed and modified raw-body requests through the adapter with disposable PostgreSQL.
  status: completed
- id: package
  content: Run the local Vercel build and inspect generated routing and function artifacts.
  status: completed
- id: handoff
  content: Recorded build and test evidence, reviewed the local commit, and held the main handoff because external auto-deployment could not be ruled out.
  status: completed
---

# Verify the billing adapter on Vercel’s Rust runtime

Add a Vercel function that forwards requests to the existing billing router and verify its build, routing and Stripe signature handling locally. Keep deployment, account credentials and cloud configuration out of the verification path.

## Todos

- [x] Implement the billing function entrypoint, routing and deployment guards.
- [x] Exercise signed and modified raw-body requests through the adapter with disposable PostgreSQL.
- [x] Run the local Vercel build and inspect generated routing and function artifacts.
- [x] Recorded build and test evidence, reviewed the local commit, and held the main handoff because external auto-deployment could not be ruled out.

<!-- end of generated header: edit below -->

## Entrypoint and routing
`crates/z-billing-service/src/main.rs` starts a TCP listener and background cost sync. The function should use the existing `create_router` and PostgreSQL-backed `AppState` instead, without running that binary, scheduling work or starting a listener. Declare `api/billing.rs` as a Cargo binary in the root `Cargo.toml`, retaining workspace membership and standalone-service defaults. Update `Cargo.lock`. Initialize a bounded PostgreSQL pool once per warm instance; use the existing schema and explicitly migrate the disposable test DB before verification. Do not run schema migrations on every invocation.

Use the supported `vercel_runtime` Axum bridge or an equivalent Tower service. Preserve method, original path, query, headers and body bytes; never parse and reserialize webhook payloads. Add `vercel.json` routing to the billing function, checking that rewritten requests reach the intended Axum route rather than the function filename. Disable automatic Vercel Git deployments via repository configuration before shipping; check for other deployment triggers without consulting credentials or changing remote settings. If shipping cannot be separated from deployment, report the blocker rather than triggering it.

## Local evidence
Add a repeatable harness under `scripts/` using a fresh temporary PostgreSQL cluster or container, an explicit clean environment, synthetic credentials, no provider secret files and a disabled Wilder scheduler. Never inherit a database URL, load `.env` files, contact payment providers or point at a pre-existing DB. Keep the bridge and DB private to the machine and clean up on exit. Send a whitespace-sensitive signed Stripe fixture with a current timestamp through the function adapter to `POST /webhooks/stripe`; choose an event handled without provider I/O. Assert the expected handler result and, where the selected event persists a receipt, inspect that receipt. Change one whitespace byte while retaining the signature and require signature rejection. Test an additional route and a missing route to catch blanket rewrite successes.

Run focused locked Cargo checks and an actual local `vercel build` in an isolated directory with a clean HOME, no token, no real project link and no cloud pull. Inspect generated Build Output API routing and function artifacts if produced. Distinguish a successful Cargo build, a tested bridge, Vercel build packaging, and hosted ingress: none proves the next. If CLI project settings, toolchain, database binaries or the local bridge are unavailable, record the precise blocked check and the strongest safe substitute; do not create or link a project.

## Main handoff
Update `docs/vercel-rust-preview.md` with commands, observed results, storage and migration assumptions, scheduler behavior and remaining gaps. Review and ship the code through the main merge queue only under the no-deployment guard; report queued versus confirmed merged accurately. No live deployment, secrets, DNS, Render or cloud configuration changes.
