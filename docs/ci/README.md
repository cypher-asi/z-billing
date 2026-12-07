# Pending CI workflows

`postgres-tests-workflow.patch` adds `.github/workflows/postgres-tests.yml`, a
CI job that starts a `postgres:16` service and runs `scripts/test-postgres.py`
(every ignored test that needs only PostgreSQL). It lives here because the
Aura GitHub App cannot push files under `.github/workflows` until it is granted
"Workflows: Read and write".

To land it, from an up-to-date `main` with that permission (or by hand):

```
git am docs/ci/postgres-tests-workflow.patch
git rm -r docs/ci
git commit --amend --no-edit
```

`ci.yml` (which holds the production deploy job) is not changed by it.
