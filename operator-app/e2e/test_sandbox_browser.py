"""Offline Chromium check for the sandbox operator billing page's native form POSTs.

Release command (from the repository root):

    timeout -k 5s 330s /home/boxd/.venv-cloak/bin/python operator-app/e2e/test_sandbox_browser.py

The page and headers come from the real Rust renderer
(`export_sandbox_browser_page`, run via cargo). They are served from a loopback
fixture server that returns 200 "Fixture success" only when the Origin it
receives is exactly its own origin, mirroring the service's exact-origin guard.
A fixture 200 is not Stripe or provider success. Nothing leaves 127.0.0.1:
JavaScript is disabled, service workers are blocked, other hosts are routed to
a dead proxy and unresolvable, and the route guard aborts non-loopback requests.
The test never sets an Origin header or uses fetch; Chromium alone chooses it.

Chromium: $CHROME_BIN, else /home/boxd/.cloakbrowser/*/chrome.
"""

import copy
import glob
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[2]
PAGE = "/operator/billing-check"
BUTTONS = [
    ("Open test Checkout", f"{PAGE}/checkout"),
    ("Open test Customer Portal", f"{PAGE}/portal"),
    ("Read account, balance and recent transactions", f"{PAGE}/readback"),
]
CARGO = [
    "cargo", "test", "--offline", "--locked", "-p", "z-billing-service", "--lib",
    "handlers::operator::export_sandbox_browser_page", "--", "--exact",
]


def chrome_executable():
    if os.environ.get("CHROME_BIN"):
        return os.environ["CHROME_BIN"]
    found = sorted(glob.glob("/home/boxd/.cloakbrowser/*/chrome"))
    if not found:
        raise RuntimeError("Chromium not found: set CHROME_BIN")
    return found[-1]


def export_fixture(tmp):
    path = Path(tmp) / "sandbox-page.json"
    assert not path.exists()
    env = dict(os.environ, SANDBOX_BROWSER_FIXTURE_PATH=str(path))
    subprocess.run(CARGO, cwd=ROOT, env=env, check=True, timeout=240)
    if not path.is_file():
        raise AssertionError(f"cargo did not produce the fixture at {path}")
    return json.loads(path.read_text(encoding="utf-8"))


class FixtureServer:
    """Serves the exported page and records the Origin headers each POST receives."""

    def __init__(self, html, headers):
        self.posts = []
        fixture = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def reply(self, status, headers, body):
                # send_response_only: exactly the fixture headers, no Server/Date.
                self.send_response_only(status)
                for name, value in headers.items():
                    self.send_header(name, value)
                self.send_header("content-length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                if self.path == PAGE:
                    self.reply(200, headers, html.encode("utf-8"))
                else:
                    self.reply(404, {"content-type": "text/plain"}, b"Not found")

            def do_POST(self):
                self.rfile.read(int(self.headers.get("content-length") or 0))
                origins = self.headers.get_all("Origin") or []
                fixture.posts.append((self.path, origins))
                if origins == [fixture.origin]:
                    status, body = 200, b"Fixture success"
                else:
                    status, body = 403, b"Origin rejected"
                self.reply(status, {"content-type": "text/plain; charset=utf-8"}, body)

        self.httpd = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        self.origin = f"http://127.0.0.1:{self.port}"
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *exc):
        self.httpd.shutdown()
        self.httpd.server_close()


class SandboxBrowserTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.mkdtemp(prefix="sandbox-browser-")
        fixture = export_fixture(cls.tmp)
        cls.html, cls.headers = fixture["html"], fixture["headers"]
        cls.pw = sync_playwright().start()
        cls.browser = cls.pw.chromium.launch(
            executable_path=chrome_executable(),
            headless=True,
            args=[
                # Anything not bypassed goes to a dead proxy; only 127.0.0.1 resolves.
                "--proxy-server=http://127.0.0.1:9",
                "--proxy-bypass-list=127.0.0.1",
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
            ],
        )

    @classmethod
    def tearDownClass(cls):
        cls.browser.close()
        cls.pw.stop()
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def click_each(self, headers):
        """Click each form button on a fresh page load; return per-click results."""
        results = []
        with FixtureServer(self.html, headers) as server:
            context = self.browser.new_context(
                java_script_enabled=False, service_workers="block"
            )
            blocked = []

            def guard(route):
                url = urlsplit(route.request.url)
                if url.scheme == "http" and url.hostname == "127.0.0.1" and url.port == server.port:
                    route.continue_()  # never override headers
                else:
                    blocked.append(route.request.url)
                    route.abort()

            context.route("**/*", guard)
            page = context.new_page()
            try:
                for label, path in BUTTONS:
                    loaded = page.goto(server.origin + PAGE)
                    self.assertEqual(loaded.status, 200)
                    self.assertEqual(
                        loaded.headers["referrer-policy"], headers["referrer-policy"]
                    )
                    before = len(server.posts)
                    with page.expect_navigation() as nav:
                        page.get_by_role("button", name=label).click()
                    response = nav.value
                    posts = server.posts[before:]
                    self.assertEqual([p for p, _ in posts], [path], label)
                    result = (path, response.status, posts[0][1], page.inner_text("body"))
                    print(f"  {headers['referrer-policy']}: {result}", file=sys.stderr)
                    results.append(result)
            finally:
                context.close()
            self.assertEqual(blocked, [])
            return server.origin, results

    def test_same_origin_policy_sends_exact_origin(self):
        self.assertEqual(self.headers["referrer-policy"], "same-origin")
        origin, results = self.click_each(self.headers)
        for path, status, origins, body in results:
            self.assertEqual((status, origins, body), (200, [origin], "Fixture success"), path)

    def test_no_referrer_control_sends_null(self):
        headers = copy.deepcopy(self.headers)
        headers["referrer-policy"] = "no-referrer"
        _, results = self.click_each(headers)
        for path, status, origins, body in results:
            self.assertEqual((status, origins, body), (403, ["null"], "Origin rejected"), path)


if __name__ == "__main__":
    unittest.main(verbosity=2)
