# Operator console CI step (patch, not yet applied)

`operator-console-ci.patch` adds two steps to the `ci` job in
`.github/workflows/ci.yml`:

1. **Build and test operator console fixtures**, after `Test workspace`: the
   offline React build, the Node fixture suites and the route-coverage check.
2. **Check packaged operator shell**, after the prebuilt function smoke test:
   `tests/operator_packaging.py` against `.vercel/output/static`, before the
   output is packaged for release.

It ships as a patch because the GitHub App that pushes agent branches lacks the
`workflows` permission. GitHub rejects any push from it that changes a file
under `.github/workflows/`, including checkpoint refs. The workflow file is
therefore left unchanged on agent branches.

Someone with workflow rights applies it from an up-to-date checkout of the
branch:

```sh
git apply docs/ci/operator-console-ci.patch
git rm docs/ci/operator-console-ci.patch docs/ci/operator-console-ci.md
git commit -am "Run operator console checks in CI"
```

Until it is applied, run the same checks locally; see
[docs/operator-console-run.md](../operator-console-run.md).
