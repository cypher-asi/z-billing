#!/usr/bin/python3 -I
"""Linux local smoke test. First build the audited bridge with
cargo build --offline --locked -p z-billing-vercel --bin billing
Then run scripts/test-vercel-bridge.py as a non-root user (pg_config, ss required).
To test another build of the same binary, pass its path, for example the
prebuilt Vercel function:
scripts/test-vercel-bridge.py .vercel/output/functions/api/billing.func/executable
No database or environment configuration is accepted.
"""
import contextlib
import hmac
import http.client
import json
import os
from pathlib import Path
import secrets
import signal
import socket
import subprocess
import sys
import tempfile
import time
import tomllib

ROOT = Path(__file__).resolve().parents[1]
if len(sys.argv) > 2:
    sys.exit('usage: test-vercel-bridge.py [billing-binary]')
BINARY = Path(sys.argv[1]).resolve() if len(sys.argv) == 2 else ROOT / 'target/debug/billing'


def expect(actual, expected):
    if actual != expected:
        raise RuntimeError(f'expected {expected!r}, got {actual!r}')


def run(*args):
    return subprocess.run(args, check=True, capture_output=True, text=True,
                          timeout=30).stdout.strip()


@contextlib.contextmanager
def running(args, env):
    proc = subprocess.Popen(args, env=env, stdin=subprocess.DEVNULL,
                            stdout=subprocess.DEVNULL, start_new_session=True)
    try:
        yield proc
    finally:
        if proc.poll() is None:
            proc.terminate()
        try:
            proc.wait(timeout=8)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=3)


def wait_for(proc, ready):
    deadline = time.monotonic() + 12
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f'{proc.args[0]} exited during startup ({proc.returncode})')
        if ready():
            return
        time.sleep(0.05)
    raise TimeoutError(f'{proc.args[0]} did not become ready')


def exercise(port, secret, token, receipts):
    def request(method, path, status, body=None, headers=None):
        with contextlib.closing(http.client.HTTPConnection('127.0.0.1', port, timeout=4)) as client:
            client.request(method, path, body, headers or {})
            response = client.getresponse()
            expect(response.status, status)
            return response.read()

    health = json.loads(request('GET', '/health', 200))
    expect(health['status'], 'ok')
    # null for a local build; the full commit SHA for a production build.
    commit = health['commit']
    if commit is not None and not (len(commit) == 40 and set(commit) <= set('0123456789abcdef')):
        raise RuntimeError(f'/health commit must be null or a full lowercase SHA, got {commit!r}')
    request('GET', '/bridge-path-does-not-exist', 404)
    disabled = request('POST', '/internal/wilder-packs/run-scheduler', 503,
                       headers={'X-Internal-Token': token})
    expect(json.loads(disabled)['error'], 'SCHEDULER_DISABLED')

    # Unknown event: native dispatcher records a receipt without provider I/O.
    body = b'{ "id":"evt_bridge",\n  "type":"smoke.local", "data":{"object":{}} }\n'
    stamp = str(int(time.time()))
    tag = hmac.digest(secret.encode(), stamp.encode() + b'.' + body, 'sha256').hex()
    headers = {'Content-Type': 'application/json', 'Stripe-Signature': f't={stamp},v1={tag}'}
    def deliver(payload, status):
        return json.loads(request('POST', '/webhooks/stripe', status, payload, headers))

    expect(receipts(), '')
    expect(deliver(body, 200), {'received': True})
    expect(receipts(), 'evt_bridge|stripe')
    modified = body.replace(b' ', b'\t', 1)
    expect(deliver(modified, 400), {'error': 'Webhook Error: Invalid webhook signature'})
    expect(receipts(), 'evt_bridge|stripe')
    expect(deliver(body, 200), {'received': True})
    expect(receipts(), 'evt_bridge|stripe')
    return commit


def smoke(tmp):
    with (ROOT / 'Cargo.lock').open('rb') as lock:
        versions = [p['version'] for p in tomllib.load(lock)['package'] if p['name'] == 'vercel_runtime']
    if versions != ['2.4.1']:
        raise RuntimeError('Inspect SDK bind scope before running a new vercel_runtime version')
    cwd = tmp / 'empty'
    cwd.mkdir()
    # ServiceConfig also probes ../.secrets. dotenv loaders may walk to /.
    for parent in (cwd, *cwd.parents):
        for name in ('.env', '.secrets'):
            if os.path.lexists(parent / name):
                raise RuntimeError(f'unsafe working directory ancestor: {parent}')
    os.chdir(cwd)
    os.environ.clear()
    home = tmp / 'home'
    home.mkdir()
    os.environ.update(PATH='/usr/bin:/bin', HOME=str(home), LC_ALL='C')
    pg = Path(run('pg_config', '--bindir'))
    data = tmp / 'pgdata'
    sock = tmp / 'socket'
    sock.mkdir(mode=0o700)
    run(pg/'initdb', '-D', data, '-U', 'fixture', '--auth-local=trust', '--auth-host=reject')
    # No TCP at all; even the socket pathname is private and unique to this run.
    with running([pg/'postgres', '-D', data, '-k', sock, '-h', '', '-p', '5432'], os.environ) as db:
        psql = [pg/'psql', '-XAtqw', '-v', 'ON_ERROR_STOP=1', '-h', sock, '-p', '5432',
                '-U', 'fixture', '-d', 'postgres']
        def db_ready():
            pidfile = data/'postmaster.pid'
            return pidfile.exists() and pidfile.read_text().rstrip().endswith('\nready')
        wait_for(db, db_ready)
        for migration in sorted((ROOT/'crates/z-billing-store/migrations').glob('*.sql')):
            run(*psql, '-1', '-f', migration)
        with socket.socket() as probe:
            probe.bind(('127.0.0.1', 0))
            port = probe.getsockname()[1]
        secret, token = secrets.token_hex(32), secrets.token_hex(32)
        env = dict(os.environ, DATABASE_URL=f'postgresql://fixture@localhost/postgres?host={sock}&sslmode=disable',
                   STRIPE_API_KEY='offline-fixture', STRIPE_WEBHOOK_SECRET=secret,
                   PAYMENTS_INTERNAL_TOKEN=token, WILDER_PACKS_SCHEDULER_ENABLED='false',
                   AUTH_BASE_URL='http://127.0.0.1:1', VERCEL_DEV_PORT=str(port))
        # vercel_runtime 2.4.1 run() binds 127.0.0.1, not LISTEN_ADDR or PORT.
        # Check ownership too: a port allocation race must not test another server.
        with running([BINARY], env) as bridge:
            def bridge_ready():
                listeners = run('ss', '-Hlnpt', 'sport', '=', str(port)).splitlines()
                return (len(listeners) == 1 and listeners[0].split()[3] == f'127.0.0.1:{port}'
                        and f'pid={bridge.pid},' in listeners[0])
            wait_for(bridge, bridge_ready)
            commit = exercise(port, secret, token, lambda: run(*psql, '-c',
                              'SELECT event_id, source FROM processed_webhooks'))
            expect(bridge.poll(), None)
            print(f'PASS: billing pid {bridge.pid} on 127.0.0.1:{port}; health 200 (commit {commit}), missing 404, '
                  'scheduler disabled 503; signed 200, modified signature 400, replay 200; one stripe receipt')


def interrupted(signum, frame):
    raise SystemExit(128 + signum)


if __name__ == '__main__':
    os.umask(0o077)
    signal.signal(signal.SIGTERM, interrupted)
    with tempfile.TemporaryDirectory(prefix='billing-bridge-', dir='/tmp') as directory:
        try:
            smoke(Path(directory))
        finally:
            os.chdir('/')
