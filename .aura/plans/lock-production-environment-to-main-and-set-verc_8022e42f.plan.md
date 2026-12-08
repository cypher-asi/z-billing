---
name: Lock production environment to main and set VERCEL_PRODUCTION_URL
overview: Restrict the GitHub environment `zpay-vercel-production-env` of cypher-asi/zpay to the `main` branch and add the environment variable `VERCEL_PRODUCTION_URL=https://zpay.zero.tech`, using the `gh` login already on this computer, then read both back and report before and after with undo commands.
created_at: 2026-12-08T01:26:24Z
author: 7e492cb8760b4e543a27cb6def01f847d5ce96606b6efdbb1cea6e6cea387d38
machine: local
todos:
- id: restrict-branches
  content: PUT the environment with custom branch policies on, keeping can_admins_bypass true and adding no reviewers
  status: completed
- id: allow-main
  content: POST the deployment branch policy for branch main
  status: completed
- id: set-variable
  content: POST environment variable VERCEL_PRODUCTION_URL=https://zpay.zero.tech
  status: completed
- id: read-back
  content: Read back environment, branch policies, variable, secrets names and repo variables; compare with the before state
  status: completed
- id: report
  content: Report before, after, undo commands and the /health 500 finding to the channel and COO9
  status: completed
---

# Lock production environment to main and set VERCEL_PRODUCTION_URL

Restrict the GitHub environment `zpay-vercel-production-env` of cypher-asi/zpay to the `main` branch and add the environment variable `VERCEL_PRODUCTION_URL=https://zpay.zero.tech`, using the `gh` login already on this computer, then read both back and report before and after with undo commands.

## Todos

- [x] PUT the environment with custom branch policies on, keeping can_admins_bypass true and adding no reviewers
- [x] POST the deployment branch policy for branch main
- [x] POST environment variable VERCEL_PRODUCTION_URL=https://zpay.zero.tech
- [x] Read back environment, branch policies, variable, secrets names and repo variables; compare with the before state
- [x] Report before, after, undo commands and the /health 500 finding to the channel and COO9

<!-- end of generated header: edit below -->

## What the job reads and what GitHub holds today

This is a settings job on GitHub. No file in the repository changes, so there is no task branch, no commit, no changelog entry and nothing to ship.

The release workflow is already applied on `main` (`.github/workflows/ci.yml` at `5bfb1c0`, which is also the tip of `origin/main`). The `deploy-production` job runs in `environment: zpay-vercel-production-env` and reads the address as `${{ vars.VERCEL_PRODUCTION_URL }}`. Its settings check accepts only a value starting with `https://` and its error names the environment as the place to set it. `docs/vercel-rust-preview.md` ("Before the first release", step 1) says the same: an environment **variable**, "HTTPS, no path", with `https://zpay.zero.tech` as its named example. `scripts/check-vercel-health.sh` strips a trailing slash and calls `<value>/health`. So the level is the environment, the name is `VERCEL_PRODUCTION_URL` and the value is exactly `https://zpay.zero.tech`, with no trailing slash and no path. The docs name no other address, so the assignment's value stands.

Read-only calls with the `gh` login (`real-n3o`, scopes `gist`, `read:org`, `repo`, `workflow`, repository permission `admin: true`) show this state before any change:

| Setting | Today |
|---|---|
| `deployment_branch_policy` of the environment | `null` (any branch or tag may deploy) |
| `protection_rules` | `[]` (no reviewers, no wait timer) |
| `can_admins_bypass` | `true` |
| Deployment branch policies list | 404, because custom policies are off |
| Environment variables | none |
| Repository variables, and organization variables shared with the repository | none |
| Environment secrets | `VERCEL_ORG_ID` (updated 2026-12-07T17:42:39Z), `VERCEL_PROJECT_ID` (17:37:36Z), `VERCEL_TOKEN` (17:40:55Z) |

The full organization variable list is refused to this login (HTTP 403 from GitHub, needs `admin:org`). That does not block the job: the endpoint that lists organization variables shared with this repository answers and is empty, and an environment variable wins over repository and organization ones anyway.

## One finding to report, not a blocker

`GET https://zpay.zero.tech/health` answers today with HTTP 500 from Vercel (`server: Vercel`, `x-vercel-error: FUNCTION_INVOCATION_FAILED`). The domain is on Vercel and is not behind Vercel Authentication, so it is the right value for the variable. The health check will only pass once the first release puts a working function behind that domain. The report will say this plainly so nobody reads the variable being set as production being healthy.

## The three changes

Each is one `gh api` call against `repos/cypher-asi/zpay/environments/zpay-vercel-production-env`, run in this order.

- Turn on selected-branch deployment: `PUT` the environment with `deployment_branch_policy[protected_branches]=false` and `deployment_branch_policy[custom_branch_policies]=true`, plus `can_admins_bypass=true` to keep that setting at its current value. No `reviewers` and no `wait_timer` are sent, and none exist today, so no protection rule is added or lost. If GitHub rejects the `can_admins_bypass` field, the call is repeated without it and the read-back confirms the value is still `true`.
- Allow only `main`: `POST .../deployment-branch-policies` with `name=main` and `type=branch`. The `protected_branches` option is not usable here because `main` has no branch protection and no rulesets, so it would not select `main`.
- Add the variable: `POST .../variables` with `name=VERCEL_PRODUCTION_URL` and `value=https://zpay.zero.tech`, passed as raw fields so no newline or quote ends up in the value.

Between the first and second call no branch can use the environment. That is the safe direction, and nothing is dispatched during it.

## Reading back

After the changes, the same read-only calls run again and the report quotes them:

- The environment shows `deployment_branch_policy` with `custom_branch_policies: true`, `protection_rules` still without reviewers, and `can_admins_bypass: true`.
- The branch policy list holds exactly one entry, `main` of type `branch`.
- `GET .../variables/VERCEL_PRODUCTION_URL` returns the exact value `https://zpay.zero.tech`.
- The three secrets have the same names and `updated_at` times as in the table above, and repository variables are still empty.

## How the user can undo either

The report gives both commands:

```sh
# Back to "any branch" (also removes the main policy)
echo '{"deployment_branch_policy":null}' | gh api -X PUT repos/cypher-asi/zpay/environments/zpay-vercel-production-env --input -

# Remove the variable
gh variable delete VERCEL_PRODUCTION_URL --env zpay-vercel-production-env --repo cypher-asi/zpay
```

## Limits and what stops the job

Nothing else is touched: no secrets, no repository or organization settings, no workflow dispatch, no deploy, no push. If GitHub refuses any of the three calls, the job stops at that call, undoes nothing by guesswork, and reports the exact call, the HTTP status and GitHub's message. A refusal after the first call would leave the environment closed to all branches; the report would say so and give the undo command above.

The result goes to the channel as the opening lines of the final report: what was set, what it was before, and the health finding.
