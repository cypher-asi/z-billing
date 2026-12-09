# Operator console browser tests

Both suites use the installed Python Playwright and a local Chromium
(`CHROME_BIN`, or `/home/boxd/.cloakbrowser/*/chrome`). The browser can reach
only `127.0.0.1`; requests are observed, never modified, and no `Origin` header
or credential is injected. Run from the repository root.

```sh
node operator-app/build.mjs
timeout -k 5s 180s /home/boxd/.venv-cloak/bin/python operator-app/e2e/test_browser.py
timeout -k 5s 330s /home/boxd/.venv-cloak/bin/python operator-app/e2e/test_sandbox_browser.py
```

- `test_browser.py` runs the built React console against
  `fixture-server.mjs`: a locked console without a fixture grant, then search,
  confirmation before writes, a grant changing the balance readback, a quote
  leaving it unchanged, and exact-origin action POSTs.
- `test_sandbox_browser.py` exports the real sandbox billing-check page and
  headers from Rust, serves them on loopback and clicks Checkout, Customer
  Portal and readback: each must send the exact origin. A `no-referrer` control
  must send `Origin: null` and be rejected.

Fixture results are not provider, payment or production-authorization evidence.
