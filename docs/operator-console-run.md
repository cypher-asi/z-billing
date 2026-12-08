# Running and reviewing the operator console

## In production

`/`, `/operator` and `/operator/` serve the React shell. The billing service
mounts one operator endpoint, `GET /operator/api/session`, which checks a zero
sign in token and the server-side operator grant (`OPERATOR_IDENTITY_IDS`); see
[operator-identity.md](operator-identity.md) for its answers and the settings
production still needs. No workflow or action endpoint is mounted, and the
console client accepts only fixture sessions, so production still shows
**Console locked**. Live billing routes stay unmounted.

The staging billing check (`/operator/billing-check`, see
[operator-billing-check.md](operator-billing-check.md)) is a separate,
disabled-by-default Stripe test-mode page. It does not unlock the console.

## Local review (fixtures only)

```sh
cd operator-app
node build.mjs
node fixture-server.mjs --fixture-operator --port 4173
```

Open the printed `http://127.0.0.1:4173/operator` URL. Without
`--fixture-operator` the console stays locked. The server binds `127.0.0.1`,
keeps everything in memory, accepts no credentials and contacts nothing. Each
runnable workflow in `operator-app/workflows.json` is a disposable simulation;
results are labelled `Simulation:` and prove nothing about providers or
production access.

## Checks

```sh
node operator-app/build.mjs
node --test operator-app/test.mjs operator-app/fixture-access.mjs \
  operator-app/billing-scenarios.test.mjs operator-app/operations-scenarios.test.mjs \
  operator-app/fixture-server.mjs
python3 operator-app/check-coverage.py
cargo test --offline --locked -p z-billing-service --features test-auth \
  --test operator_check --test console_workflows
cargo test --offline --locked -p z-billing-service --test operator_live_billing
cargo test --offline --locked -p z-billing-vercel --test vercel_config
python3 tests/operator_packaging.py
timeout -k 5s 180s /home/boxd/.venv-cloak/bin/python operator-app/e2e/test_browser.py
timeout -k 5s 330s /home/boxd/.venv-cloak/bin/python operator-app/e2e/test_sandbox_browser.py
```

The browser suites use the installed Python Playwright and a local Chromium
(`CHROME_BIN`); CI does not run them. CI (`.github/workflows/ci.yml`) runs the
offline build, the Node fixture suites, the route-coverage check and
`tests/operator_packaging.py --static` on the packaged output. Route coverage is explained in
[operator-console-coverage.md](operator-console-coverage.md), and what each test
establishes in [operator-evidence.md](operator-evidence.md).
