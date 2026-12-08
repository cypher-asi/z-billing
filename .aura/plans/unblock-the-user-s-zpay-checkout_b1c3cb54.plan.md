---
name: Unblock the user's zpay checkout
overview: Remove the stale `.git/index.lock` in `/home/n3o/code/zpay`, then stash only the two blocking task records so `main` can fast-forward. Nothing else in that checkout is touched, and nothing is shipped from my worktree.
created_at: 2026-12-08T01:44:52Z
author: dec4e437b058c3642aa6ea15f6e31d9478227ed4fc4b1505f2b9eb473baa9a2b
machine: local
todos:
- id: recheck-lock
  content: Recheck that .git/index.lock is the same stale file with no live holder
  status: completed
- id: remove-lock
  content: Delete the stale .git/index.lock if the recheck holds
  status: completed
- id: recheck-files
  content: Recheck branch, HEAD, the two files and the stash list right before stashing
  status: completed
- id: stash-two
  content: Stash only the two blocking task records with a named message (copy saved as 1e308a4; harness sandbox refused the working-tree revert, so undo the index side effect)
  status: completed
- id: anchor-ref
  content: Point refs/kept/main-task-edits-20261207 at the stash commit
  status: completed
- id: verify
  content: Verify kept blobs, unchanged rest of checkout, and fast-forward dry run (kept copy and unchanged checkout confirmed; dry run still fails because the sandbox refused the working-tree revert)
  status: completed
- id: report
  content: Report diff summary, where the edits are kept, restore command, lock cause and final state to COO9
  status: completed
---

# Unblock the user's zpay checkout

Remove the stale `.git/index.lock` in `/home/n3o/code/zpay`, then stash only the two blocking task records so `main` can fast-forward. Nothing else in that checkout is touched, and nothing is shipped from my worktree.

## Todos

- [x] Recheck that .git/index.lock is the same stale file with no live holder
- [x] Delete the stale .git/index.lock if the recheck holds
- [x] Recheck branch, HEAD, the two files and the stash list right before stashing
- [x] Stash only the two blocking task records with a named message (copy saved as 1e308a4; harness sandbox refused the working-tree revert, so undo the index side effect)
- [x] Point refs/kept/main-task-edits-20261207 at the stash commit
- [x] Verify kept blobs, unchanged rest of checkout, and fast-forward dry run (kept copy and unchanged checkout confirmed; dry run still fails because the sandbox refused the working-tree revert)
- [x] Report diff summary, where the edits are kept, restore command, lock cause and final state to COO9

<!-- end of generated header: edit below -->

## What the checkout looks like now

I inspected `/home/n3o/code/zpay` with read-only commands; the harness did not refuse access. It is on `main` at 16a2694, 0 ahead and 27 behind `origin/main` (1c9b3ab), with no merge or rebase in progress.

The checkout holds more than the two files in the brief, but only those two block the update. I compared all 46 incoming paths with every modified, staged and untracked path, and the overlap is exactly these two:

- `.aura/tasks/01a2515f835f0082.json` changes `state` from running to completed and bumps `updated_ms`. The incoming commit makes the same state change with a later timestamp.
- `.aura/tasks/01a25221c8c80001.json` changes `state` from running to open and bumps `updated_ms`. The incoming commit instead fills in `items` with nine todos and keeps the state as running.

The rest stays where it is and does not block a fast-forward:

- A third modified record, `.aura/tasks/01a25227c5cd000f.json`, is not changed by the incoming commits.
- Two new plan files under `.aura/plans/` are staged; the incoming commits do not add them.
- About 125 untracked task records and `Pasted image.png` are present; none collide with files the incoming commits add.
- Three stash entries already exist, the newest named "Preserve local Aura task before sync".

## What holds the lock

`.git/index.lock` is a stale file left by a `git commit -a` that started at 18:02:39 and never finished. The evidence:

- The lock was created at 18:02:39, the same instant as `.git/COMMIT_EDITMSG`, whose template lists the three modified records and the two plan files as changes to be committed.
- Read as an index, the lock differs from `.git/index` only in having those three records staged.
- `.git/.COMMIT_EDITMSG.swp` names the editor: Vim 9.2, pid 3196874, user n3o, on this host. No process with that pid exists.
- No git or editor process is running under any user, and no process has a file open under `.git`.
- No commit was made: the last `HEAD` reflog entry is the 15:18:37 fast-forward.

I could not tell whether the user or an agent started that commit. None of my commands created the lock; all of mine ran with optional locks off.

## Setting the edits aside

Everything below runs in `/home/n3o/code/zpay`, and the state is checked again immediately before each changing step because the user may be running git there too.

- Recheck the lock: same inode (122320134) and 18:02:39 timestamp, still no git or editor process and no open file under `.git`. If all hold, delete `.git/index.lock`. If the lock is gone, do nothing to it; if it is a different lock or a live process holds it, leave it and report the process.
- Recheck the two files: still on `main` at 16a2694, still modified, and the stash list has not gained an entry holding them. If the user has already stashed or reverted them, change nothing and report. If their content changed, record the new diff and continue.
- Stash only the two paths:

```sh
git stash push -m "Kept for user: local edits to two Aura task records blocking main fast-forward (2026-12-07)" -- .aura/tasks/01a2515f835f0082.json .aura/tasks/01a25221c8c80001.json
```

- Point `refs/kept/main-task-edits-20261207` at the new stash commit with `git update-ref`. The stash stack is shared by every agent worktree of this repository, so an agent's `git stash pop` or `drop` elsewhere could otherwise remove the entry.

The command to bring the edits back will be `git restore --source=refs/kept/main-task-edits-20261207 --worktree -- <the two paths>`. It works before or after the fast-forward and overwrites whatever those two files hold at that point. A plain `git stash pop` would conflict once `main` has moved, since both sides change the same lines.

## Checking the result

- The kept commit holds the exact edits: its blobs for the two paths must be bf9efd8 and 467ba97, the hashes of the files as they are now.
- `git status` shows the two files clean, and the third record, the two staged plans and the untracked files unchanged; `HEAD` is still 16a2694 on `main`.
- A dry run of the fast-forward checkout against a copy of the index (`git read-tree -n -m -u HEAD origin/main` with `GIT_INDEX_FILE` pointing at the copy) exits 0. Today it fails on the first of the two files.

## Decisions

- **Stash rather than a patch file.** It is what the user tried, what the earlier "before sync" entry used, and it sets aside and reverts in one git command.
- **Only the two paths.** The third record, the staged plans and the untracked files do not block the update, so they stay untouched.
- **One extra ref under `refs/kept/`.** It is local, never pushed, and keeps the edits reachable if the shared stash entry is popped or dropped.
- **The lock is deleted, not kept.** Its content is the current index plus the three records staged, all of which remain in the working tree or the stash.
- **The Vim swap file stays.** `.git/.COMMIT_EDITMSG.swp` blocks nothing; the user can delete it.
- **No fast-forward by me, and nothing to ship.** The local git agent updates `main`; my worktree has no changes, so there is no branch, changelog entry or `git_ship`.

## What could go wrong

- The harness writes these task records itself (two were last rewritten at 17:16:20 during what looks like a restart). If it rewrites either file before the git agent fast-forwards, the block returns; the report will say so.
- If the harness refuses writes in the user's checkout, I stop and report exactly what was refused and by what.
- If anything differs from the findings above at build time (branch, `HEAD`, a live git process), I change nothing further and report.
