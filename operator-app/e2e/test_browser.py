"""Chromium test of the operator console against the loopback fixture server.

Builds nothing: run `node operator-app/build.mjs` first. Then, from the repo root:

    timeout -k 5s 180s /home/boxd/.venv-cloak/bin/python operator-app/e2e/test_browser.py

Set CHROME_BIN to a local Chromium if /home/boxd/.cloakbrowser has none. The
browser can reach only the fixture's 127.0.0.1 port; requests are observed,
never modified, and no Origin or credential is injected.
"""
import os
import re
import selectors
import subprocess
import unittest
from contextlib import contextmanager
from pathlib import Path
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

APP = Path(__file__).resolve().parents[1]
# Key material, not prose that names a key prefix.
SECRET = re.compile(r'\b(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{8,}|\bwhsec_[A-Za-z0-9]{8,}|Bearer\s+[A-Za-z0-9._~+/-]{8,}|-----BEGIN [A-Z ]*PRIVATE KEY-----')


@contextmanager
def fixture_server(authorized):
    cmd = ['node', 'fixture-server.mjs', '--port', '0'] + (['--fixture-operator'] if authorized else [])
    # No ambient credentials: the fixture needs only PATH.
    proc = subprocess.Popen(cmd, cwd=APP, env={'PATH': os.environ['PATH']}, stdout=subprocess.PIPE, text=True)
    try:
        with selectors.DefaultSelector() as sel:
            sel.register(proc.stdout, selectors.EVENT_READ)
            if not sel.select(timeout=10):
                raise RuntimeError('fixture server did not start')
        line = proc.stdout.readline().strip()
        match = re.fullmatch(r'Fixture only: (http://127\.0\.0\.1:[1-9]\d*)/operator', line)
        if not match:
            raise RuntimeError(f'unexpected fixture banner: {line!r}')
        yield match[1]
    finally:
        proc.terminate()
        proc.wait(timeout=5)
        proc.stdout.close()


class ConsoleBrowser(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not (APP / 'dist' / 'index.html').is_file():
            raise RuntimeError('operator-app/dist missing; run node operator-app/build.mjs first')
        chrome = os.getenv('CHROME_BIN') or next(iter(sorted(Path('/home/boxd/.cloakbrowser').glob('*/chrome'))), None)
        if not chrome:
            raise RuntimeError('set CHROME_BIN to a local Chromium')
        cls.pw = sync_playwright().start()
        cls.browser = cls.pw.chromium.launch(executable_path=str(chrome), timeout=15000, args=[
            '--disable-background-networking', '--disable-quic', '--disable-extensions',
            '--proxy-server=http://127.0.0.1:9', '--proxy-bypass-list=127.0.0.1',
            '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1'])

    @classmethod
    def tearDownClass(cls):
        cls.browser.close()
        cls.pw.stop()

    def open_console(self, authorized):
        server = fixture_server(authorized)
        origin = server.__enter__()
        self.addCleanup(server.__exit__, None, None, None)
        ctx = self.browser.new_context(service_workers='block')
        self.addCleanup(ctx.close)
        self.origin, self.posts, self.violations = origin, [], []

        def guard(route):
            req = route.request
            if not req.url.startswith(origin + '/'):
                self.violations.append(f'off-fixture request: {req.method} {req.url}')
                return route.abort()
            headers = req.all_headers()
            if 'authorization' in headers or SECRET.search(req.url + str(headers) + (req.post_data or '')):
                self.violations.append('credential in browser request')
                return route.abort()
            if req.method == 'POST':
                self.posts.append((urlsplit(req.url).path.rsplit('/', 1)[-1], req.post_data_json, headers.get('origin')))
            route.continue_()  # observed, never modified

        ctx.route('**/*', guard)
        page = ctx.new_page()
        page.set_default_timeout(5000)
        page.on('pageerror', lambda err: self.violations.append(f'page error: {err}'))
        page.goto(origin + '/operator/')
        return page

    def card(self, page, title):
        return page.get_by_role('article', name=title, exact=True)

    def run_read(self, page, title):
        card = self.card(page, title)
        card.get_by_role('button', name='Get readback').click()
        status = card.get_by_role('status')
        expect(status).to_contain_text('ok — Simulation:')
        return status.inner_text()

    def test_denied_console_stays_locked(self):
        page = self.open_console(authorized=False)
        expect(page.get_by_role('heading', name='Sign in')).to_be_visible()
        expect(page.locator('.wordmark-name')).to_have_text('zero sign in')
        expect(page.get_by_label('Access token')).to_be_visible()
        expect(page.get_by_role('article')).to_have_count(0)
        # The only control is the sign-in button, disabled until a token is entered.
        expect(page.get_by_role('button')).to_have_count(1)
        expect(page.get_by_role('button', name='Sign in')).to_be_disabled()
        self.assertEqual(self.posts, [], 'a locked console sends no actions')
        self.assertEqual(self.violations, [])

    def test_authorized_console_workflows(self):
        page = self.open_console(authorized=True)
        expect(page.get_by_role('heading', name='Workflow catalog')).to_be_visible()
        self.assertEqual(page.evaluate('React.version'), '18.3.1')
        articles = page.get_by_role('article')
        expect(articles).to_have_count(27)

        # Reference-only and blocked workflows offer nothing to activate.
        for kind_label in ('Protocol guide', 'Blocked'):
            cards = page.locator('article', has=page.locator('.tag', has_text=re.compile(f'^{kind_label}$')))
            self.assertGreater(cards.count(), 0, kind_label)
            for i in range(cards.count()):
                expect(cards.nth(i).locator('button, input, select, a[href], [tabindex]')).to_have_count(0)

        search = page.get_by_role('searchbox', name='Find a workflow')
        search.fill('credits-grant')
        expect(articles).to_have_count(1)
        search.fill('')
        expect(articles).to_have_count(27)
        self.assertEqual(self.posts, [], 'rendering and searching send no actions')

        grant = page.locator('article', has=page.locator('code', has_text=re.compile('^credits-grant$')))
        grant_title = grant.get_by_role('heading').inner_text()
        balance_title = page.locator('article', has=page.locator('code', has_text=re.compile('^balance$'))).get_by_role('heading').inner_text()
        quote_title = page.locator('article', has=page.locator('code', has_text=re.compile('^usage-quote$'))).get_by_role('heading').inner_text()

        run = grant.get_by_role('button', name='Run simulation')
        confirm = grant.get_by_role('checkbox')
        expect(run).to_be_disabled()
        expect(confirm).not_to_be_checked()

        before = self.run_read(page, balance_title)
        self.assertIn('balance=0 cents', before)

        confirm.check()
        expect(run).to_be_enabled()
        run.click()
        expect(grant.get_by_role('status')).to_contain_text('Granted 500 cents')
        expect(confirm).not_to_be_checked()
        expect(run).to_be_disabled()
        expect(self.card(page, balance_title).get_by_role('status')).to_contain_text('Stale after a write')

        after = self.run_read(page, balance_title)
        self.assertIn('balance=500 cents', after)
        quote = self.run_read(page, quote_title)
        self.assertIn('unchanged at 500 cents', quote)
        self.assertIn('balance=500 cents', self.run_read(page, balance_title))

        self.assertEqual([(a, b) for a, b, _ in self.posts], [
            ('balance', {'confirm': False}),
            ('credits-grant', {'confirm': True}),
            ('balance', {'confirm': False}),
            ('usage-quote', {'confirm': False}),
            ('balance', {'confirm': False}),
        ])
        # The console's own fetch POSTs carry the exact origin (same-origin referrer policy).
        self.assertEqual({o for _, _, o in self.posts}, {self.origin})
        self.assertFalse(SECRET.search(page.locator('body').inner_text()))
        self.assertEqual(self.violations, [])


if __name__ == '__main__':
    unittest.main(verbosity=2)
