---
name: Prepare the CI workflow branch for the user to push
overview: 'The push under the user''s login cannot be made from an agent without defeating the harness''s push guard, so the build prepares and verifies the branch locally and hands the user two commands: push it and open the PR. Nothing is pushed by me.'
created_at: 2026-12-08T01:21:14Z
author: c475db95d9118a1f0680c04ae5a222750de03d1eb09c0eb11d618133f6789759
machine: local
todos:
- id: start-branch
  content: Start a task branch from origin/main with git_start_task
  status: completed
- id: apply-patches
  content: Apply both patches with git am, remove docs/ci and the Pending note, commit as the README says
  status: completed
- id: verify-change
  content: Check patch-ids and the diff against origin/main match the reviewed patches
  status: completed
- id: name-branch
  content: Create the local branch land-ci-workflows at the result, without pushing
  status: completed
- id: check-origin
  content: Check whether the branch and a PR are on origin; watch checks to the end if they are
  status: completed
- id: report
  content: Report the block, the identity findings and the two commands the user runs
  status: completed
---

# Prepare the CI workflow branch for the user to push

The push under the user's login cannot be made from an agent without defeating the harness's push guard, so the build prepares and verifies the branch locally and hands the user two commands: push it and open the PR. Nothing is pushed by me.

## Todos

- [x] Start a task branch from origin/main with git_start_task
- [x] Apply both patches with git am, remove docs/ci and the Pending note, commit as the README says
- [x] Check patch-ids and the diff against origin/main match the reviewed patches
- [x] Create the local branch land-ci-workflows at the result, without pushing
- [x] Check whether the branch and a PR are on origin; watch checks to the end if they are
- [x] Report the block, the identity findings and the two commands the user runs

<!-- end of generated header: edit below -->

## What the assignment asked and why it stops short

The assignment was to apply the two reviewed patches under `docs/ci`, push one new branch with the user's own GitHub login, open a PR against `main` and watch its checks. Everything up to the push is possible. The push itself is not, and this plan does not try to force it.

## What I found about the push

A user credential exists and it is the right one. In my command environment `git credential fill` for `https://github.com/cypher-asi/zpay.git` answers `username=real-n3o`, through the `gh auth git-credential` helper in `~/.gitconfig`. `gh auth status` shows that account with the `repo` and `workflow` scopes, and it has admin on the repository. A plain `git push` from a terminal on this computer would go out as real-n3o and GitHub would accept the workflow files.

The harness does not let an agent make that push. `crates/exec/aura-exec-tools/src/fs_tools/cmd/push_guard.rs` in aura-harness says "No push leaves `run_command` for a remote" and enforces it twice: it refuses any command whose words run `git push` (or write `/git/refs` through `gh api` or `curl`), and it sets `GIT_CONFIG_COUNT` with four `pushInsteadOf` rules that rewrite every push URL to `aura-blocked-push://use-git_ship/`. I can see those variables in my environment.

The harness's own push tools are no way through either. The repository's activity log shows every agent branch created by `cypher-asi-aura[bot]`, including ones made from this computer, so `git_push` and `git_ship` would go out as the App and be refused for workflow files, exactly as before. The assignment says to stop in that case.

There is a second control behind this. `AURA_GITHUB_APP_WORKFLOWS` is not set in the environment my commands see, and `docs/configuration.md` in aura-harness gives its default as off, "because a workflow change can read the repository's Actions secrets". That would explain why accepting the Workflows permission on the installation changed nothing.

## Decision: no workaround

There are ways to get a push past the guard, such as hiding it in a script, clearing the `GIT_CONFIG_*` variables, or building the commit through GitHub's API with the user's token. I am not using any of them. The guard is a deliberate limit on what agents may send to a remote, and the user's go-ahead to use their login, relayed by the coordinator, is not an instruction to switch that limit off. Only the user can do the push or change the setting.

## What the build does instead

The build makes the branch ready so that the user's part is two commands in a terminal, with nothing to apply by hand and no change to their working tree.

- Start a task branch with `git_start_task` from `origin/main`, which is `b6d268d` both locally and on GitHub right now.
- Follow `docs/ci/README.md` exactly: `git am docs/ci/postgres-tests-workflow.patch docs/ci/vercel-release-workflow.patch`, `git rm -r docs/ci`, the README's `sed` on `docs/vercel-rust-preview.md` (it removes the "Pending" note on line 79 and the blank line after it), then commit with the README's message.
- If `git am` stops, run `git am --abort`, change nothing and report. `git apply --check` passed for both patches on `b6d268d` during planning.
- Prove the applied change is the reviewed one: the `git patch-id --stable` of each applied commit must equal that of its patch file, and `git diff --stat origin/main HEAD` must show only `.github/workflows/postgres-tests.yml` added, `.github/workflows/ci.yml` changed, `docs/ci` removed and two lines gone from `docs/vercel-rust-preview.md`.
- Point a local branch named `land-ci-workflows` at the result with `git branch`, so the README's push and PR commands work as written. My worktree shares its repository with `/home/n3o/code/zpay`, so the branch is visible there without touching the user's files.
- Do not call `git_ship`, `git_push` or `git_commit_push`. The harness's automatic checkpoint of this branch will be refused by GitHub for the same workflow reason; that is expected and harmless.

## What the user runs

From any terminal on this computer:

```sh
git -C /home/n3o/code/zpay push -u origin land-ci-workflows
gh pr create --repo cypher-asi/zpay --base main --head land-ci-workflows \
  --title "Land the pending CI workflow changes" \
  --body "Applies docs/ci/*.patch (reviewed) and removes docs/ci. Must be merged by a person: the Aura GitHub App cannot write workflow files."
```

The alternative is for the user, as the harness's operator, to give agents a sanctioned way to do it; that is their call and not something I change.

## After the push

Watching checks is read-only and allowed. At the end of the build I check once whether `land-ci-workflows` is on origin and a PR is open. If it is, I watch every check to the end with `gh pr checks --watch` and report each result, including the new PostgreSQL workflow's first run, without changing anything if it fails. If it is not there yet, the report says the branch is ready and waiting, and the checks can be watched as soon as the PR exists.

## What could go wrong

- `main` may move before the user pushes. The PR would still open; if `ci.yml` changed on `main` it would show a conflict, and the patch should be regenerated rather than resolved by hand, as the README says.
- The commits made by `git am` keep the patches' authors (RUS696 and the Aura bot) with this computer's git identity as committer. That is what the README's own steps produce.
