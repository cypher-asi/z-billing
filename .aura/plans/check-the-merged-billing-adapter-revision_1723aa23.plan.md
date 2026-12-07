---
name: Check the merged billing adapter revision
overview: Identify the exact locally available merged Git tree before running either gate. Report a revision mismatch instead of reusing results from the adapter branch.
created_at: 2026-12-07T17:07:46Z
author: 146770b6ad01519526db9366f95441e4624c45e8409fe92b03c3302a3fc3c291
machine: local
todos:
- id: revision
  content: Identify the locally available merged adapter tree or record its absence.
  status: completed
- id: gate
  content: 'Recorded both checks as not run on da66585: the merged tree contains neither the billing function nor its Vercel routing.'
  status: completed
---

# Check the merged billing adapter revision

Identify the exact locally available merged Git tree before running either gate. Report a revision mismatch instead of reusing results from the adapter branch.

## Todos

- [x] Identify the locally available merged adapter tree or record its absence.
- [x] Recorded both checks as not run on da66585: the merged tree contains neither the billing function nor its Vercel routing.

<!-- end of generated header: edit below -->

## Revision prerequisite
Local `main` and cached `origin/main` resolve to `da66585`. Neither `api/billing.rs` nor `vercel.json` exists there. Adapter candidate `6c8529c` is reachable from a task branch, not either main ref. Inspect all available local main refs for the renamed repository before selecting a target. Do not merge or substitute candidate files.

## Conditional local checks
If a merged adapter tree is available, export only its build inputs into a clean scratch directory. Run the local Vercel build offline with synthetic settings and exercise its executable with the disposable PostgreSQL raw-body harness. Record the exact SHA, output routes, signed and modified request results, and receipt count. Otherwise report both checks blocked on the missing merged tree. No source changes, network fetch, push, deployment, or live credentials are needed.
