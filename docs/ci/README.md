# Pending CI workflows

Two reviewed changes under `.github/workflows` are carried here as patches
instead of being on `main`:

| Patch | What it does |
|---|---|
| `postgres-tests-workflow.patch` | Adds `.github/workflows/postgres-tests.yml`, a CI job that starts a `postgres:16` service and runs `scripts/test-postgres.py` (every ignored test that needs only PostgreSQL). `ci.yml` is not changed by it. |
| `vercel-release-workflow.patch` | Changes `.github/workflows/ci.yml`: `ci` also builds the production Vercel output (`scripts/build-vercel-prebuilt.sh`) and smoke-tests it; `deploy-production` deploys that output with `vercel deploy --prebuilt --prod`, requires `ci.yml@main` at the tip of `main`, and ends with a read-only health check. Described in `docs/vercel-rust-preview.md` ("GitHub Actions"). |

## Why they are patches

The Aura GitHub App cannot push files under `.github/workflows`. GitHub refuses
every such push, including agents' checkpoint pushes, with:

```
refusing to allow a GitHub App to create or update workflow `.github/workflows/ci.yml` without `workflows` permission
```

This was still the case after "Workflows: Read and write" was accepted on the
cypher-asi installation. Decision (coordinator, with the user): split the work.
Everything outside `.github/workflows` lands through the merge queue; the
workflow changes wait here for a person. The scripts and tests the patches use
are already on `main`, so nothing else is needed.

Until `vercel-release-workflow.patch` is merged, `ci.yml` on `main` still has
the old `deploy-production` job. **Do not start a production release before
then.**

## Landing them (a person, with their own GitHub login)

The App cannot write workflow files, so both the push and the merge must be
done by a person: the merge queue cannot merge this PR. Applying the patches
deploys nothing; `deploy-production` only runs on a manual dispatch.

```sh
git fetch origin
git switch -c land-ci-workflows origin/main
git am docs/ci/postgres-tests-workflow.patch docs/ci/vercel-release-workflow.patch
git rm -r docs/ci
sed -i '/^> \*\*Pending: the workflow change is not on `main` yet/,+1d' docs/vercel-rust-preview.md
git commit -am "Remove the pending-workflow patches now that they are applied"
git push -u origin land-ci-workflows
gh pr create --repo cypher-asi/zpay --base main --head land-ci-workflows \
  --title "Land the pending CI workflow changes" \
  --body "Applies docs/ci/*.patch (reviewed) and removes docs/ci. Must be merged by a person: the Aura GitHub App cannot write workflow files."
```

On macOS use `sed -i ''` instead of `sed -i`. To land only one patch, pass only
that file to `git am` and delete only that patch and its row above.

Then wait for CI on the PR and merge it yourself in GitHub. If `git am` stops
with a conflict, `ci.yml` on `main` has changed since the patch was made: run
`git am --abort` and ask for the patch to be regenerated instead of resolving
it by hand, so the applied change stays the reviewed one.

After the merge, the owner steps in `docs/vercel-rust-preview.md` ("Before the
first release") still apply before any release.
