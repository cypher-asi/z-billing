---
name: Verify Vercel Rust preview readiness
overview: Correct the onboarding record to name Vercel Functions as the intended Rust test runtime. Prepare and validate an isolated local health function without connecting or deploying the billing service.
created_at: 2026-12-07T16:41:23Z
author: 146770b6ad01519526db9366f95441e4624c45e8409fe92b03c3302a3fc3c291
machine: local
todos:
- id: record
  content: Correct the runtime record and document observed connection status.
  status: completed
- id: probe
  content: Prepare and locally test an isolated Rust health function.
  status: completed
- id: readiness
  content: Record runtime-fit limits, test results and the review gate.
  status: in_progress
---

# Verify Vercel Rust preview readiness

Correct the onboarding record to name Vercel Functions as the intended Rust test runtime. Prepare and validate an isolated local health function without connecting or deploying the billing service.

## Todos

- [x] Correct the runtime record and document observed connection status.
- [x] Prepare and locally test an isolated Rust health function.
- [~] Record runtime-fit limits, test results and the review gate.

<!-- end of generated header: edit below -->

## Connection status
The onboarding record in `.aura/plans/vercel-setup-without-deployment_1ea6c299.plan.md` covers agent tools, not service hosting. Add a superseding note there and link to `docs/vercel-rust-preview.md`. In this checkout neither `.vercel/project.json` nor `.vercel/repo.json` exists. `vercel whoami --non-interactive` failed locally with CLI 63.1.2 (error 13), so the account and remote Git integration are unknown, not confirmed disconnected. Document the operator check: use a working CLI, run `vercel whoami`, use `vercel login` only if needed, and verify the intended team and project read-only.

## Rust runtime fit
Vercel’s [Rust runtime guide](https://vercel.com/docs/functions/runtimes/rust) describes a beta function bridge with `vercel_runtime` v2 and a Cargo binary under `api/`. The repository root is a virtual Cargo workspace with an Axum server as its default member, not that function layout. Document the distinction between a healthy Rust function and a working billing service. Use repository manifests and documentation to identify storage and process-lifetime assumptions, including whether the selected backend requires persistent local disk.

## A local test target, not a deployment
Prepare `examples/vercel-rust-smoke/` as a self-contained Cargo project with its own workspace boundary, lockfile and a single static health function. It must not depend on private billing crates, credentials, databases or provider clients. Run local formatting, build and handler tests; record any blocker without claiming hosted verification. Document that only this isolated directory is eligible for a later reviewed preview, not the repository root. Review must precede upload, project linking, Git integration or preview creation. Do not change Render, billing plans, environment settings, routing or deployment automation.
