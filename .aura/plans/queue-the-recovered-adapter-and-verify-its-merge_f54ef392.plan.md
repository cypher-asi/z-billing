---
name: Queue the recovered adapter and verify its merge
overview: Use the owner’s no-deployment confirmation to resume normal review. Verify both the local Vercel package and its executable from the exact commit that lands on main.
created_at: 2026-12-07T17:22:23Z
author: 146770b6ad01519526db9366f95441e4624c45e8409fe92b03c3302a3fc3c291
machine: local
todos:
- id: recover
  content: Prepare the focused adapter diff and update the handoff record.
  status: pending
- id: merge
  content: Submit through normal review and identify the confirmed merge SHA.
  status: pending
- id: verify
  content: Build the merged tree offline and test its packaged executable with synthetic webhooks.
  status: pending
---

# Queue the recovered adapter and verify its merge

Use the owner’s no-deployment confirmation to resume normal review. Verify both the local Vercel package and its executable from the exact commit that lands on main.

## Todos

- [ ] Prepare the focused adapter diff and update the handoff record.
- [ ] Submit through normal review and identify the confirmed merge SHA.
- [ ] Build the merged tree offline and test its packaged executable with synthetic webhooks.

<!-- end of generated header: edit below -->

## Submit the recovered change
The reviewed starting point is `1c266d0bc9a9604f99479e7b4a165d374bfd3de6`. Start a clean task branch from current `main` and apply its focused diff, preserving unrelated work separately. Update the stale deployment-blocker text in `docs/vercel-rust-preview.md` to record the owner confirmation, not a claim of deployment. Keep `vercel.json` deployment suppression and static restrictions intact. Review and use `git_ship` for normal queue checks, resolving failures without bypassing review.

## Test the executable that actually landed
Identify the queue-generated merge SHA and verify its reachability from remote `main`. Export only that revision’s build inputs. Run the network-isolated local `vercel build` with synthetic settings, clean HOME and cached native toolchain. Check the emitted route, static file list and mapped executable. Within the scratch export, point `target/debug/billing` at that exact mapped executable because `scripts/test-vercel-bridge.py` expects that path. Confirm binary identity before running the harness.

Use only its disposable PostgreSQL cluster, synthetic signing credentials and disabled scheduler. Record signed, one-byte-modified and replay responses plus receipt count. Report merge SHA and results separately from hosted ingress, which will not be tested. Do not deploy, link a project, use production databases or contact `zpay.zero.tech`.
