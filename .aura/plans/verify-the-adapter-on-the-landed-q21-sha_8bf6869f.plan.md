---
name: Verify the adapter on the landed q21 SHA
overview: Wait for q21 (fix 14ce1ac) to reach zpay main, then run the offline Vercel packaging check and the signed, modified and replayed webhook checks on that exact merge commit's executable.
created_at: 2026-12-07T19:37:45Z
author: 146770b6ad01519526db9366f95441e4624c45e8409fe92b03c3302a3fc3c291
machine: local
todos:
- id: land
  content: 'q21 landed: remote main = 0ef015e3019f456d19a7107fb129daef99aefe1a (parents 30176556 + 14ce1ac), contains the [build] table.'
  status: completed
- id: verify
  content: 'On 0ef015e3: offline native vercel build passed; catch-all route to /api/billing, only .gitkeep static, filePathMap executable = target/release/billing (x86-64 ELF). Harness on that same file: health 200, missing 404, scheduler 503, signed 200, modified 400, replay 200, one receipt. Scratch removed.'
  status: completed
- id: report
  content: Send the SHA and results to REV80 and COO9.
  status: completed
- id: queue
  content: 'Superseded by the q21 plan''s ''land'' todo: the fix is queued as q21 and landing is tracked there.'
  status: cancelled
---

# Verify the adapter on the landed q21 SHA

Wait for q21 (fix 14ce1ac) to reach zpay main, then run the offline Vercel packaging check and the signed, modified and replayed webhook checks on that exact merge commit's executable.

## Todos

- [x] q21 landed: remote main = 0ef015e3019f456d19a7107fb129daef99aefe1a (parents 30176556 + 14ce1ac), contains the [build] table.
- [x] On 0ef015e3: offline native vercel build passed; catch-all route to /api/billing, only .gitkeep static, filePathMap executable = target/release/billing (x86-64 ELF). Harness on that same file: health 200, missing 404, scheduler 503, signed 200, modified 400, replay 200, one receipt. Scratch removed.
- [x] Send the SHA and results to REV80 and COO9.
- [-] Superseded by the q21 plan's 'land' todo: the fix is queued as q21 and landing is tracked there.

<!-- end of generated header: edit below -->

## Where things stand
COO9 moved q21 (`aura/vercel-build-table-eng67`, head `14ce1ac102b1c219b2f48cab2df71e2ea92cf024`) to the front of the queue. At 19:37 UTC, remote `main` was still q20 (`301765567c2a51d698db43a252dd83011a188dfc`), `14ce1ac` was not an ancestor of it, and GitHub listed no PR for the branch. The fix adds an empty `[build]` table to `.cargo/config.toml`. An offline build of q20 with that one file changed already packaged the billing function. A helper started earlier (engineer #86) is waiting for the fix to land and will run the checks below. Its result is used only if it reports the actual q21 merge SHA.

## Watch the queue
Poll with `git fetch origin main` and `gh pr list --head aura/vercel-build-table-eng67` until `14ce1ac` is an ancestor of remote `main`, then take the first first-parent merge commit after it as the landed SHA. I have no `queue_status` tool. If q21 still has no PR and `main` is unchanged after a reasonable wait (about 30 minutes from COO9's nudge), report what Git and GitHub show so COO9 can raise it. If the queue reports a failure on q21, repair it on the same branch, run the failing command locally, and ship again with `git_ship`.

## Check the landed executable
From the landed SHA, export only the Cargo manifests, `.cargo/config.toml`, `crates`, `api`, `vercel.json`, `vercel-static` and `scripts/test-vercel-bridge.py` into a fresh scratch directory. Reuse the existing network-denied offline fixture: synthetic project settings, a clean home, cached crates and `VERCEL_BUILD_IMAGE=offline-native`. Confirm that the catch-all route points to `/api/billing`, that the only static file is `.gitkeep`, and that `filePathMap.executable` points to the built binary. Point `target/debug/billing` at that mapped executable, check it is the same file, and run the bridge harness with a cleared environment. The harness uses a disposable socket-only PostgreSQL cluster, synthetic Stripe credentials and the scheduler turned off. Record the health and missing-route responses, and the signed (expect 200), one-byte-modified (expect 400) and replayed (expect 200 with exactly one receipt) results. Then remove the scratch directory.

## Report
Send the landed SHA and the results to REV80 and COO9. A pass here is a local result, not proof of hosted Vercel routing. No deployment, project linking, production database or contact with `zpay.zero.tech`.
