#!/usr/bin/env python3
"""Test scripts/check-deploy-drift.py without touching GitHub or production.

Usage: scripts/test-check-deploy-drift.py

The script under test runs against one stub on 127.0.0.1 that answers both
the GitHub API and the production host's `GET /health`. Each case checks the
exit status and the report, and every case checks that the stub received only
GET requests and that the GitHub token never reached the production host.
"""
import http.server
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / 'scripts/check-deploy-drift.py'
REPO = 'cypher-asi/zpay'
TOKEN = 'ghs_stubtoken0123456789'
NOW = '2026-12-09T12:00:00Z'


def sha(n):
    return f'{n:x}' * 40 if n < 16 else f'{n:040x}'


OLD, A, B, C = sha(1), sha(10), sha(11), sha(12)

GREEN = [('Build and test', 'success'), ('PostgreSQL tests / PostgreSQL tests', 'success'),
         ('Release gate', 'success'), ('Deploy to Vercel production', 'success')]
SUPERSEDED = [('Build and test', 'success'), ('PostgreSQL tests / PostgreSQL tests', 'success'),
              ('Release gate', 'success'), ('Deploy to Vercel production', 'skipped')]
DEPLOY_FAILED = [('Build and test', 'success'), ('PostgreSQL tests / PostgreSQL tests', 'success'),
                 ('Release gate', 'success'), ('Deploy to Vercel production', 'failure')]
TESTS_FAILED = [('Build and test', 'failure'), ('PostgreSQL tests / PostgreSQL tests', 'success'),
                ('Release gate', 'skipped'), ('Deploy to Vercel production', 'skipped')]
PG_FAILED = [('Build and test', 'success'), ('PostgreSQL tests / PostgreSQL tests', 'failure'),
             ('Release gate', 'skipped'), ('Deploy to Vercel production', 'skipped')]


class Stub:
    def __init__(self):
        self.requests = []
        self.reset()

    def reset(self):
        self.runs = []          # newest first
        self.jobs = {}          # run id -> [(name, conclusion)]
        self.finished = {}      # run id -> completed_at
        self.compare = {}       # (base, head) -> (status, ahead_by, behind_by)
        self.health = (200, {'status': 'ok', 'service': 'z-billing', 'version': '0.1.0', 'commit': A})
        self.api_failure = None

    def add_run(self, run_id, head, jobs=None, finished='2026-12-09T11:00:00Z', status='completed', event='push'):
        self.runs.append({'id': run_id, 'head_sha': head, 'head_branch': 'main', 'event': event,
                          'status': status, 'conclusion': None, 'updated_at': finished,
                          'html_url': f'https://github.com/{REPO}/actions/runs/{run_id}'})
        self.jobs[run_id] = jobs or []
        self.finished[run_id] = finished


STUB = Stub()


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body):
        data = json.dumps(body).encode() if not isinstance(body, bytes) else body
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def refuse(self):
        STUB.requests.append(self.command)
        self.reply(405, {'message': 'method not allowed'})

    do_POST = do_PUT = do_PATCH = do_DELETE = do_HEAD = refuse

    def do_GET(self):
        STUB.requests.append(self.command)
        path = urlsplit(self.path).path
        if path == '/health':
            if self.headers.get('Authorization'):
                STUB.requests.append('Authorization sent to the production host')
            status, body = STUB.health
            return self.reply(status, body)
        if self.headers.get('Authorization') != f'Bearer {TOKEN}':
            return self.reply(401, {'message': 'Bad credentials'})
        prefix = f'/repos/{REPO}'
        if not path.startswith(prefix):
            return self.reply(404, {'message': 'Not Found'})
        path = path[len(prefix):]
        if STUB.api_failure:
            return self.reply(STUB.api_failure, {'message': 'stub failure'})
        if path == '/actions/workflows/ci.yml/runs':
            return self.reply(200, {'total_count': len(STUB.runs), 'workflow_runs': STUB.runs})
        match = re.fullmatch(r'/actions/runs/(\d+)/jobs', path)
        if match:
            run_id = int(match.group(1))
            done = STUB.finished[run_id]
            jobs = [{'name': name, 'status': 'completed', 'conclusion': conclusion,
                     'completed_at': done} for name, conclusion in STUB.jobs[run_id]]
            return self.reply(200, {'total_count': len(jobs), 'jobs': jobs})
        match = re.fullmatch(r'/compare/([0-9a-f]+)\.\.\.([0-9a-f]+)', path)
        if match and match.groups() in STUB.compare:
            status, ahead, behind = STUB.compare[match.groups()]
            return self.reply(200, {'status': status, 'ahead_by': ahead, 'behind_by': behind})
        return self.reply(404, {'message': 'Not Found'})


FAILURES = []


def run_check(port, tmp, *extra):
    summary = tmp / 'summary.md'
    summary.write_text('')
    env = {'PATH': os.environ.get('PATH', '/usr/bin:/bin'), 'GITHUB_TOKEN': TOKEN,
           'GITHUB_STEP_SUMMARY': str(summary), 'GITHUB_ACTIONS': 'true'}
    base = f'http://127.0.0.1:{port}'
    result = subprocess.run(
        [sys.executable, str(SCRIPT), '--api-url', base, '--production-url', base, '--repo', REPO,
         '--now', NOW, *extra],
        env=env, capture_output=True, text=True, timeout=120)
    return result.returncode, result.stdout + result.stderr, summary.read_text()


def case(name, port, tmp, expect_status, present=(), absent=(), extra=()):
    STUB.requests.clear()
    status, output, summary = run_check(port, tmp, *extra)
    problems = []
    if status != expect_status:
        problems.append(f'exit {status}, expected {expect_status}')
    for text in present:
        if text not in output and text not in summary:
            problems.append(f'missing {text!r}')
    for text in absent:
        if text in output or text in summary:
            problems.append(f'unexpected {text!r}')
    bad = [r for r in STUB.requests if r != 'GET']
    if bad:
        problems.append(f'stub saw non-GET or credential leaks: {bad}')
    if TOKEN in output or TOKEN in summary:
        problems.append('token printed')
    if problems:
        FAILURES.append(name)
        print(f'FAIL {name}: ' + '; '.join(problems))
        print('  output: ' + output.replace('\n', '\n  '))
    else:
        print(f'ok   {name}')
    STUB.reset()


def main():
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    port = server.server_address[1]
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)

        STUB.add_run(3, A, GREEN)
        case('production serves the newest green commit', port, tmp, 0,
             present=('Result:** production serves the newest green commit', f'`{A[:12]}`'))

        # The gap ENG153 found: A passed but was superseded by B, B failed.
        STUB.add_run(4, B, TESTS_FAILED, finished='2026-12-09T11:10:00Z')
        STUB.add_run(3, A, SUPERSEDED, finished='2026-12-09T11:05:00Z')
        STUB.health = (200, {'status': 'ok', 'commit': OLD})
        STUB.compare[(A, OLD)] = ('behind', 0, 1)
        case('superseded green commit never deployed is drift', port, tmp, 1,
             present=('Result: drift.', f'production serves {OLD[:12]}, 1 commit(s) behind',
                      f'newest green main commit {A[:12]}', '::error title=Production deploy drift::'))

        STUB.add_run(4, B, PG_FAILED, finished='2026-12-09T11:10:00Z')
        STUB.add_run(3, A, GREEN, finished='2026-12-09T11:05:00Z')
        case('red PostgreSQL tests make a commit red', port, tmp, 0,
             present=(f'Newest green `main` commit: `{A[:12]}`',))

        STUB.add_run(3, A, DEPLOY_FAILED, finished='2026-12-09T11:00:00Z')
        STUB.health = (200, {'status': 'ok', 'commit': OLD})
        STUB.compare[(A, OLD)] = ('behind', 0, 2)
        case('tests passed but the deploy failed is drift', port, tmp, 1,
             present=('Result: drift.', '2 commit(s) behind'))

        STUB.add_run(3, A, GREEN, finished='2026-12-09T11:50:00Z')
        STUB.health = (200, {'status': 'ok', 'commit': OLD})
        STUB.compare[(A, OLD)] = ('behind', 0, 1)
        case('behind within the deploy window passes', port, tmp, 0,
             present=('within the deploy window (20 min)', '::notice'), absent=('Result: drift',))

        STUB.add_run(3, A, GREEN, finished='2026-12-09T11:50:00Z')
        STUB.health = (200, {'status': 'ok', 'commit': OLD})
        STUB.compare[(A, OLD)] = ('behind', 0, 1)
        case('a shorter grace turns the same lag into drift', port, tmp, 1,
             present=('Result: drift.',), extra=('--grace-minutes', '5'))

        STUB.add_run(5, C, status='in_progress', finished=None)
        STUB.add_run(3, A, GREEN, finished='2026-12-09T11:00:00Z')
        STUB.health = (200, {'status': 'ok', 'commit': OLD})
        STUB.compare[(A, OLD)] = ('behind', 0, 1)
        case('a newer run still going allows more time', port, tmp, 0,
             present=('a newer `main` run is still going', f'`{C[:12]}`', '::warning'))

        STUB.add_run(5, C, status='in_progress', finished=None)
        STUB.add_run(3, A, GREEN, finished='2026-12-09T09:00:00Z')
        STUB.health = (200, {'status': 'ok', 'commit': OLD})
        STUB.compare[(A, OLD)] = ('behind', 0, 1)
        case('a newer run does not hide drift forever', port, tmp, 1, present=('Result: drift.',))

        STUB.add_run(3, A, GREEN)
        STUB.health = (200, {'status': 'ok', 'commit': C})
        STUB.compare[(A, C)] = ('ahead', 1, 0)
        case('production ahead of the newest green commit warns', port, tmp, 0,
             present=('1 commit(s) ahead', '::warning'))

        STUB.add_run(3, A, GREEN)
        STUB.health = (200, {'status': 'ok', 'commit': C})
        STUB.compare[(A, C)] = ('diverged', 1, 1)
        case('production on a commit off main is drift', port, tmp, 1, present=('diverged',))

        STUB.add_run(3, A, GREEN)
        STUB.health = (200, {'status': 'ok', 'commit': C})
        case('production on an unknown commit is drift', port, tmp, 1,
             present=('a commit GitHub does not know',))

        STUB.add_run(3, A, GREEN)
        STUB.health = (200, {'status': 'ok', 'service': 'z-billing', 'version': '0.1.0'})
        case('production without a commit fails', port, tmp, 1,
             present=('does not report the commit it serves', 'Result: check failed.'))

        STUB.add_run(3, A, GREEN)
        STUB.health = (200, {'status': 'ok', 'commit': 'not-a-sha<script>'})
        case('production with a malformed commit fails', port, tmp, 1,
             present=('does not report the commit',), absent=('<script>',))

        STUB.add_run(3, A, GREEN)
        STUB.health = (500, b'A server error has occurred')
        case('production health 500 fails', port, tmp, 1, present=('answered 500',))

        STUB.add_run(4, B, TESTS_FAILED)
        case('no green run fails', port, tmp, 1, present=('no green ci.yml run for main',))

        STUB.add_run(3, A, GREEN)
        STUB.api_failure = 403
        case('a refused GitHub API call fails', port, tmp, 1, present=('answered 403',))

        STUB.add_run(4, B, GREEN, event='pull_request')
        STUB.add_run(3, A, GREEN)
        case('pull request runs are ignored', port, tmp, 0,
             present=(f'Newest green `main` commit: `{A[:12]}`',))

        status, output, _ = run_check(port, tmp, '--production-url', 'http://zpay.zero.tech')
        if status != 2:
            FAILURES.append('plain http production URL is refused')
            print(f'FAIL plain http production URL is refused: exit {status}\n{output}')
        else:
            print('ok   plain http production URL is refused')
    server.shutdown()
    if FAILURES:
        print(f'{len(FAILURES)} case(s) failed: {FAILURES}')
        return 1
    print('PASS: every case')
    return 0


if __name__ == '__main__':
    sys.exit(main())
