---
name: Land the tested adapter through review
overview: Recover the local-only adapter commit, submit its focused diff through the zpay merge queue, and verify the resulting main commit rather than the candidate.
created_at: 2026-12-07T17:09:27Z
author: 146770b6ad01519526db9366f95441e4624c45e8409fe92b03c3302a3fc3c291
machine: local
todos:
- id: recover
  content: Recover the adapter diff onto current main and check deployment safeguards.
  status: completed
- id: submit
  content: 'Submission withheld: current main has a completed Vercel deployment status; owner confirmation that branch and queue pushes cannot deploy is required.'
  status: cancelled
- id: verify
  content: No merged adapter SHA exists to verify; candidate-only results are reported separately.
  status: cancelled
---

# Land the tested adapter through review

Recover the local-only adapter commit, submit its focused diff through the zpay merge queue, and verify the resulting main commit rather than the candidate.

## Todos

- [x] Recover the adapter diff onto current main and check deployment safeguards.
- [-] Submission withheld: current main has a completed Vercel deployment status; owner confirmation that branch and queue pushes cannot deploy is required.
- [-] No merged adapter SHA exists to verify; candidate-only results are reported separately.

<!-- end of generated header: edit below -->

## Why the adapter is missing
GitHub returned no PR for the candidate SHA or branch, and the branch is absent from the remote. The repository reports admin access for the current GitHub identity. Recover `6c8529c` onto a clean task branch based on current `main`, keeping unrelated work and task state out of the PR. Review changes in `Cargo.toml`, `Cargo.lock`, `api/billing.rs`, `vercel.json`, the static output directory, smoke documentation and `scripts/test-vercel-bridge.py` against current main, fixing conflicts or stale claims. Preserve the existing service entrypoint.

## Normal review without deployment
Keep Vercel automatic Git deployments disabled and static output restricted. GitHub returned no configured repo hooks or deployment records and listed only CodeQL as an Actions workflow; this is not evidence of external Render settings. Check commit statuses and existing queue practice for deployment suppression. If needed, obtain owner confirmation for external triggers before a push or queue-generated merge that could deploy. Never change provider configuration or use deployment credentials. Submit via `git_ship`, follow review and required checks, and repair failures on the PR branch. Do not bypass review or directly update main.

## Verify what merged
Resolve the actual queue merge SHA from the PR and verify it is on remote main. Export that immutable tree and run a network-isolated local Vercel native build using synthetic project settings. Inspect the emitted catch-all route, executable mapping and static output. Run the emitted executable with the disposable PostgreSQL harness, synthetic Stripe credentials and disabled scheduler; record signed success, rejection after a one-byte change, and replay receipt count. Report the PR, merge SHA and actual outcomes, or the specific remaining gate. No hosted requests, deployments or live credentials.
