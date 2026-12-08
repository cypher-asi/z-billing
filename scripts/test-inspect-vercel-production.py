#!/usr/bin/env python3
"""Test scripts/inspect-vercel-production.py without touching Vercel or any real database.

Usage: scripts/test-inspect-vercel-production.py    (Linux, non-root; needs PostgreSQL server binaries)

The script under test runs against a stub of the Vercel API on 127.0.0.1 and a
throwaway PostgreSQL cluster on a private Unix socket. Each case checks the
report and exit status, and every case checks two rules:
- the stub received nothing but GET requests;
- none of the secret-like values planted in the stub's responses (token, IDs,
  database URL parts, variable values, hook and deployment URLs, log lines)
  appears in stdout, stderr or the job summary.
No environment configuration is accepted; the environment is cleared.
"""
import contextlib
import hashlib
import http.server
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / 'scripts/inspect-vercel-production.py'
MIGRATIONS = sorted((ROOT / 'crates/z-billing-store/migrations').glob('*.sql'))


def canary(prefix):
    return prefix + secrets.token_hex(12)


TOKEN, ORG, PROJECT = canary('tok'), canary('team_'), canary('prj_')
PASSWORD, DB_USER_NOTE = canary('pw'), canary('dbuser')
PLANTED = {
    'token': TOKEN, 'org': ORG, 'project': PROJECT, 'password': PASSWORD,
    'email': canary('mail') + '@example.com', 'hook': canary('hook'), 'bypass': canary('bypass'),
    'stripe': canary('sk_live_'), 'deployment-url': canary('zpay-') + '-team.vercel.app',
    'log-user': DB_USER_NOTE, 'log-line': canary('unrecognised'), 'env-id': canary('env'),
    'commit-message': canary('message'), 'build-command': canary('tool --token '),
    'domain': canary('internal-') + '.example.com', 'branch': canary('feature/'), 'level': canary('level'),
    'health-status': canary('status'), 'error-code': canary('code_'), 'log-type': canary('Secret'),
    'ignore-command': canary('exit '), 'preview-id': canary('id'), 'bad-sha': canary('sha'),
}
SERVING = 'dpl_SERVING' + 'a1B2' * 6


class Stub:
    """Mutable behaviour of the stub API; cases change it between runs."""

    def __init__(self):
        self.requests = []
        self.reset()

    def reset(self):
        self.database_url = None
        self.database_type = 'encrypted'
        self.database_targets = ['production', 'preview']
        self.root_directory = None
        self.health = 500
        self.ignore_command = 'exit 0'
        self.health_status = 'ok'
        self.restricted_token = False
        self.silent_log = False
        self.alias = SERVING
        self.production_target = True
        self.requests.clear()

    def project(self):
        return {
            'id': PROJECT, 'accountId': ORG, 'name': 'zpay', 'rootDirectory': self.root_directory,
            'framework': None, 'nodeVersion': '22.x', 'buildCommand': PLANTED['build-command'],
            'commandForIgnoringBuildStep': self.ignore_command, 'autoAssignCustomDomains': True,
            'link': {'type': 'github', 'org': 'cypher-asi', 'repo': 'zpay', 'productionBranch': 'main',
                     'createdAt': 1796000000000,
                     'deployHooks': [{'url': 'https://api.vercel.com/v1/integrations/deploy/' + PLANTED['hook']}]},
            'gitProviderOptions': {'createDeployments': 'enabled'},
            'protectionBypass': {PLANTED['bypass']: {'scope': 'automation-bypass'}},
            'env': [{'key': 'STRIPE_API_KEY', 'value': PLANTED['stripe'], 'type': 'encrypted'}],
            'targets': {'production': {'id': SERVING, 'readyState': 'READY', 'createdAt': 1796650000000,
                                       'meta': {'githubCommitSha': 'a' * 40}}} if self.production_target else {},
        }

    def deployments(self):
        def one(uid, target, state, source, sha, created, ref='main'):
            return {'uid': uid, 'target': target, 'readyState': state, 'source': source, 'created': created,
                    'url': PLANTED['deployment-url'],
                    'meta': {'githubCommitSha': sha, 'githubCommitRef': ref,
                             'githubCommitMessage': PLANTED['commit-message']}}
        return {'deployments': [
            one(SERVING, 'production', 'READY', 'git', 'a' * 40, 1796650000000),
            one('dpl_PREVIEW' + 'c3D4' * 6, None, 'READY', 'git', 'b' * 40, 1796640000000, 'aura/some-branch'),
            one('dpl_ERRORxyz' + 'e5F6' * 6, 'production', 'ERROR', 'cli', 'c' * 40, 1796630000000),
            one(PLANTED['preview-id'], None, PLANTED['level'], PLANTED['level'], PLANTED['bad-sha'], 1796620000000,
                PLANTED['branch']),
        ]}

    def variables(self):
        return {'envs': [
            {'id': PLANTED['env-id'], 'key': 'DATABASE_URL', 'type': self.database_type,
             'target': self.database_targets, 'value': 'encrypted-blob'},
            {'id': 'env_other', 'key': 'STRIPE_API_KEY', 'type': 'sensitive', 'target': ['production'],
             'value': PLANTED['stripe']},
            {'id': 'env_unrelated', 'key': 'SOMETHING_ELSE', 'type': 'plain', 'target': ['production'],
             'value': PLANTED['stripe']},
        ]}

    def logs(self):
        lines = [
            {'level': 'error', 'message': 'Error: "billing function requires DATABASE_URL"',
             'requestPath': '/health', 'responseStatusCode': 500, 'source': 'serverless'},
            {'level': 'error', 'responseStatusCode': 500, 'source': 'serverless',
             'message': 'Error: Database(PgDatabaseError { code: "28P01", message: "password authentication '
                        f'failed for user \\"{DB_USER_NOTE}\\"" }})'},
            {'level': PLANTED['level'], 'responseStatusCode': 0, 'source': 'serverless',
             'message': f'{PLANTED["log-line"]} {PLANTED["log-type"]}(x) kind: {PLANTED["log-type"]} '
                        f'code: "{PASSWORD[:5].upper()}" signal: {PLANTED["log-user"]} '
                        f'panicked at /home/{PLANTED["log-user"]}/src/main.rs:10:5'},
            {'level': 'info', 'responseStatusCode': 500, 'source': 'serverless',
             'message': 'INFO Starting zpay Service\nINFO Service configuration loaded \x1b[2mdatabase\x1b[0m'
                        '\x1b[2m=\x1b[0m"rocksdb"\nError: "DATABASE_URL is required (RocksDB backend not compiled)"'
                        '\nNode.js process exited with exit status: 1. os error 111'},
            {'level': 'error', 'message': 'thread main panicked at api/billing.rs:17:10: exit status 101',
             'responseStatusCode': 500, 'source': 'serverless'},
            {'level': 'info', 'message': '', 'source': 'delimiter'},
        ]
        return ''.join(json.dumps(line) + '\n' for line in lines)


STUB = Stub()


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body):
        data = body.encode() if isinstance(body, str) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        if status >= 500:
            self.send_header('x-vercel-error', 'FUNCTION_INVOCATION_FAILED')
        self.end_headers()
        self.wfile.write(data)

    def refuse(self):
        STUB.requests.append(self.command)
        self.reply(405, {'error': {'code': 'method_not_allowed'}})

    do_POST = do_PUT = do_PATCH = do_DELETE = do_HEAD = refuse

    def do_GET(self):
        STUB.requests.append(self.command)
        url = urlsplit(self.path)
        path, query = url.path.strip('/').split('/'), parse_qs(url.query)
        if path == ['health']:
            if self.headers.get('Authorization'):
                STUB.requests.append('Authorization sent to the production host')
            if STUB.health == 200:
                return self.reply(200, {'status': STUB.health_status})
            return self.reply(STUB.health, 'A server error has occurred')
        if self.headers.get('Authorization') != f'Bearer {TOKEN}':
            return self.reply(403, {'error': {'code': 'forbidden', 'message': 'Not authorized', 'invalidToken': True}})
        if path == ['v2', 'user']:
            if STUB.restricted_token:
                return self.reply(404, {'error': {'code': 'not_found'}})
            return self.reply(200, {'user': {'id': 'usr_owner123', 'email': PLANTED['email']}})
        if path[:2] == ['v2', 'teams']:
            if STUB.restricted_token:
                return self.reply(403, {'error': {'code': 'team_unauthorized'}})
            ok = path[2:] == [ORG]
            return self.reply(200 if ok else 404, {'id': ORG} if ok else {'error': {'code': 'not_found'}})
        if query.get('teamId') != [ORG]:
            return self.reply(403, {'error': {'code': 'forbidden', 'message': f'No access to {ORG}'}})
        if path == ['v7', 'deployments']:
            return self.reply(200, STUB.deployments())
        if path[:2] == ['v4', 'aliases']:
            return self.reply(200, {'deploymentId': STUB.alias, 'projectId': PROJECT, 'alias': path[2]})
        if path[:2] == ['v13', 'deployments']:
            return self.reply(200, {'id': SERVING, 'readyState': 'READY', 'target': 'production', 'source': 'git',
                                    'projectId': PROJECT,
                                    'createdAt': 1796650000000, 'url': PLANTED['deployment-url'],
                                    'env': ['SERVICE_API_KEY', 'SOMETHING_ELSE', PLANTED['log-line']],
                                    'projectSettings': {'rootDirectory': None},
                                    'meta': {'githubCommitSha': 'a' * 40, 'githubCommitRef': 'main'}})
        if path[:2] in (['v9', 'projects'], ['v10', 'projects'], ['v1', 'projects']) and path[2:3] != [PROJECT]:
            return self.reply(404, {'error': {'code': 'not_found', 'message': f'Project not found in {ORG}'}})
        rest = path[3:]
        if rest == []:
            return self.reply(200, STUB.project())
        if rest == ['domains']:
            return self.reply(200, {'domains': [{'name': '127.0.0.1', 'verified': True},
                                                {'name': PLANTED['domain'], 'verified': False,
                                                 'redirect': PLANTED['domain']}]})
        if rest == ['env'] and path[0] == 'v10':
            return self.reply(200, STUB.variables())
        if rest == ['env', PLANTED['env-id']]:
            readable = STUB.database_type != 'sensitive'
            return self.reply(200, {'key': 'DATABASE_URL', 'type': STUB.database_type, 'decrypted': readable,
                                    **({'value': STUB.database_url} if readable else {})})
        if rest == ['deployments', SERVING, 'runtime-logs']:
            if STUB.silent_log:
                time.sleep(20)   # like Vercel: no response until there is an entry to send
                return None
            return self.reply(200, STUB.logs())
        return self.reply(404, {'error': {'code': PLANTED['error-code']}})


def run(*args, **kwargs):
    done = subprocess.run([str(a) for a in args], capture_output=True, text=True, timeout=60, **kwargs)
    if done.returncode != 0:
        raise RuntimeError(f'{Path(str(args[0])).name} failed: {done.stderr.strip()}')
    return done.stdout.strip()


def server_binaries():
    """Find initdb: pg_config's bindir, else a Debian server package's."""
    candidates = sorted(Path('/usr/lib/postgresql').glob('*/bin'), reverse=True)
    if Path('/usr/bin/pg_config').exists():
        candidates.insert(0, Path(run('/usr/bin/pg_config', '--bindir')))
    for bindir in candidates:
        if all((bindir / tool).exists() for tool in ('initdb', 'postgres', 'psql')):
            return bindir
    raise RuntimeError('no PostgreSQL server binaries (initdb, postgres, psql) found')


@contextlib.contextmanager
def postgres(tmp):
    """A throwaway cluster on a private socket, migrated the way sqlx records it."""
    pg = server_binaries()
    data, sock = tmp / 'pgdata', tmp / 'socket'
    sock.mkdir(mode=0o700)
    run(pg / 'initdb', '-D', data, '-U', 'fixture', '--auth-local=trust', '--auth-host=reject')
    server = subprocess.Popen([str(pg / 'postgres'), '-D', str(data), '-k', str(sock), '-h', '', '-p', '5432'],
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        psql = [pg / 'psql', '-XAtqw', '-v', 'ON_ERROR_STOP=1', '-h', sock, '-p', '5432', '-U', 'fixture',
                '-d', 'postgres']
        deadline = time.monotonic() + 30
        while not ((data / 'postmaster.pid').exists()
                   and (data / 'postmaster.pid').read_text().rstrip().endswith('\nready')):
            if server.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError('PostgreSQL did not start')
            time.sleep(0.05)
        run(*psql, '-c', 'CREATE TABLE _sqlx_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL, '
            'installed_on TIMESTAMPTZ NOT NULL DEFAULT now(), success BOOLEAN NOT NULL, checksum BYTEA NOT NULL, '
            'execution_time BIGINT NOT NULL)')
        for migration in MIGRATIONS:
            run(*psql, '-1', '-f', migration)
            digest = hashlib.sha384(migration.read_bytes()).hexdigest()
            run(*psql, '-c', f"INSERT INTO _sqlx_migrations VALUES ({int(migration.name[:4])}, 'fixture', now(), "
                f"true, decode('{digest}', 'hex'), 1)")
        url = f'postgresql://fixture:{PASSWORD}@localhost/postgres?host={sock}&sslmode=disable'
        yield url, lambda sql: run(*psql, '-c', sql), pg
    finally:
        server.terminate()
        server.wait(30)


def inspect(tmp, port, pg, *arguments, **overrides):
    """Run the script; return (exit status, everything it wrote anywhere)."""
    summary = tmp / 'summary.md'
    summary.write_text('')
    env = {'PATH': f'{pg}:/usr/bin:/bin', 'LC_ALL': 'C', 'HOME': str(tmp), 'GITHUB_STEP_SUMMARY': str(summary),
           'VERCEL_API_BASE': f'http://127.0.0.1:{port}', 'VERCEL_PRODUCTION_URL': f'http://127.0.0.1:{port}',
           'VERCEL_TOKEN': TOKEN, 'VERCEL_ORG_ID': ORG, 'VERCEL_PROJECT_ID': PROJECT, 'INSPECT_LOG_SECONDS': '2'}
    env.update(overrides)
    done = subprocess.run([sys.executable, str(SCRIPT), *arguments], env=env, capture_output=True, text=True,
                          timeout=120, cwd=tmp, check=False)
    output = done.stdout + done.stderr + summary.read_text()
    for name, value in PLANTED.items():
        if value in output:
            raise AssertionError(f'planted {name} value leaked into the output')
    for fragment in ('postgresql://', 'postgres://', str(tmp / 'socket')):
        if fragment in output:
            raise AssertionError(f'a database URL part ({fragment[:12]}...) leaked into the output')
    if set(STUB.requests) != {'GET'}:
        raise AssertionError(f'the stub saw methods other than GET: {sorted(set(STUB.requests))}')
    if done.stdout != summary.read_text():
        raise AssertionError('stdout and the job summary differ')
    return done.returncode, output


def check(name, result, status, present=(), absent=()):
    code, output = result
    problems = [f'exit status {code}, expected {status}'] if code != status else []
    problems += [f'missing: {text!r}' for text in present if text not in output]
    problems += [f'unexpected: {text!r}' for text in absent if text in output]
    if problems:
        print(output)
        raise AssertionError(f'{name}: ' + '; '.join(problems))
    print(f'ok: {name}')


def cases(tmp, port, url, sql, pg):
    STUB.database_url = url
    check('healthy database, failing function', inspect(tmp, port, pg), 1, present=(
        '`VERCEL_TOKEN`: accepted', '`VERCEL_ORG_ID`: a team this token can read',
        '`VERCEL_PROJECT_ID`: found, project name: zpay', 'Root Directory: repository root',
        'Build command override: set (not shown)', 'Ignored Build Step command: exit 0 (never build)',
        'Git connection: github, `cypher-asi/zpay`, production branch: main', 'Deploy hooks: 1 (URLs not shown)',
        'the root `vercel.json` is the file Vercel reads',
        'Newest 4 deployments read; 2 target Production (ERROR 1, READY 1); 2 do not',
        '**A Production deployment that built successfully exists.** Newest: dpl_SERVINGa, commit `aaaaaaa`',
        '| dpl_PREVIEWc | preview | READY | git | bbbbbbb | aura/... |',
        '| unknown | preview | other | other | unknown | another branch |',
        'The project has 2 domains (names not shown); 1 unverified, 1 redirecting',
        'host is a domain of this project: verified yes, redirects elsewhere no',
        'host is aliased to deployment dpl_SERVINGa, which belongs to this project',
        'It was created with 3 environment variable names, 1 of them among the project\'s 3 today. '
        # The deployment has only the deprecated name of ZPAY_API_KEY, which still supplies the key.
        'Has: `SERVICE_API_KEY`. Does not have: `DATABASE_URL`, `STRIPE_API_KEY`, `STRIPE_WEBHOOK_SECRET`.',
        'Not set for Production: `ZPAY_API_KEY`',
        '`GET /health` on the production host answered 500, `x-vercel-error: FUNCTION_INVOCATION_FAILED`',
        'Runtime log of the serving deployment: 5 lines in 2 seconds (error 3, info 1, other 1)',
        'Recognised cause: **`DATABASE_URL` is not set for the function** (x2)',
        'stage: service binary started (x1)', 'stage: configuration loaded without `DATABASE_URL` (x1)',
        'os error 111 (x1)',
        'Recognised cause: **PostgreSQL rejected the user or password** (x1)',
        'Recognised cause: **the function panicked** (x2)',
        'Rust type PgDatabaseError (x1)', 'SQLSTATE 28P01 (x1)', 'panic at api/billing.rs:17 (x1)',
        "panic outside this repository's own files (x1)", 'exit status 101 (x1)',
        '3 variables; 2 are read by the code', '`STRIPE_API_KEY`: sensitive, production',
        '**Preview deployments use the same `DATABASE_URL` variable as Production**',
        'Expected from `crates/z-billing-store/migrations`: versions 1-7, 9-12, 14-16 (14 files)',
        'Read through the Production `DATABASE_URL` returned by the Vercel API.',
        'Connected read-only (`transaction_read_only` on)',
        'Applied successfully: versions 1-7, 9-12, 14-16 (14)', '**All 14 expected migrations are applied.**',
        'Blocks a release: `GET /health` on the production host did not answer 200 with status ok (3 of 3 requests).',
    ), absent=('SOMETHING_ELSE', 'Missing', 'Could not read', 'Every section was read'))

    STUB.health = 200
    check('healthy function', inspect(tmp, port, pg), 0, absent=('Blocks a release', 'Warning'), present=(
        '`GET /health` on the production host answered 200, status ok',
        'Every section was read and all expected migrations are applied.'))
    STUB.restricted_token = True
    check('restricted token', inspect(tmp, port, pg), 0, absent=('not accepted', 'not usable', 'Blocks a release'), present=(
        '`VERCEL_TOKEN`: accepted for this project, and restricted: `GET /v2/user` answered 404 (not_found)',
        '`VERCEL_ORG_ID`: confirmed, it is the owner of the project. The token may not read the team record itself '
        '(`GET /v2/teams/{team}` answered 403 (team_unauthorized))',
        '`VERCEL_PROJECT_ID`: found, project name: zpay; its owner matches `VERCEL_ORG_ID`.'))
    STUB.restricted_token = False
    STUB.silent_log = True
    check('silent log stream', inspect(tmp, port, pg), 0, absent=('Could not read',), present=(
        'the stream stayed silent for 2 seconds',))
    STUB.silent_log = False
    STUB.health_status, STUB.ignore_command = PLANTED['health-status'], PLANTED['ignore-command']
    check('unlisted values are not echoed', inspect(tmp, port, pg), 1, present=(
        'answered 200, status not ok', 'Ignored Build Step command: a custom command (not shown)',
        'Blocks a release: `GET /health` on the production host did not answer 200 with status ok'))
    STUB.health_status, STUB.ignore_command = 'ok', 'exit 0'

    STUB.production_target, STUB.alias = False, None
    check('no deployment serves the domain', inspect(tmp, port, pg), 1, present=(
        'Project has no current production deployment.', '**No deployment serves the production domain.**',
        'Runtime log not read: no deployment was identified for the domain.',
        'Blocks a release: no deployment was found serving the production domain.'))
    STUB.production_target, STUB.alias = True, SERVING

    STUB.database_type, STUB.database_targets = 'sensitive', ['production']
    check('sensitive DATABASE_URL, no INSPECT_DATABASE_URL', inspect(tmp, port, pg), 0,
          absent=('Could not read', 'Blocks a release', 'Connected read-only', 'Every section was read'), present=(
              'stored as type sensitive', 'Sensitive variables are write-only, so no token can read it; that is expected.',
              'Set the GitHub secret `INSPECT_DATABASE_URL`', 'Preview deployments have no `DATABASE_URL`',
              '**Not checked:** Production\'s `DATABASE_URL` is a sensitive variable',
              '- Warning: database not checked (sensitive variable).',
              'Every check that could run passed; the warnings above name what was not checked.'))
    check('sensitive DATABASE_URL, INSPECT_DATABASE_URL set', inspect(tmp, port, pg, INSPECT_DATABASE_URL=url), 0,
          absent=('Could not read', 'Blocks a release', 'Warning', 'Not checked'), present=(
              'The migration check uses the `INSPECT_DATABASE_URL` secret instead.',
              'Read through the GitHub secret `INSPECT_DATABASE_URL`.',
              'Connected read-only (`transaction_read_only` on)', '**All 14 expected migrations are applied.**',
              'Every section was read and all expected migrations are applied.'))
    check('INSPECT_DATABASE_URL that is not a URL', inspect(tmp, port, pg, INSPECT_DATABASE_URL=PASSWORD), 1, present=(
        '`INSPECT_DATABASE_URL` is set but is not a PostgreSQL URL with a host and a user',
        'Could not read: database (`INSPECT_DATABASE_URL` is not a usable PostgreSQL URL).'))
    STUB.database_type, STUB.database_targets = 'encrypted', ['production', 'preview']
    check('INSPECT_DATABASE_URL preferred, missing migrations fail',
          inspect(tmp, port, pg, INSPECT_DATABASE_URL=url.replace('/postgres?', '/template1?')), 1, present=(
              'Read through the GitHub secret `INSPECT_DATABASE_URL`.',
              'Worth a look: `INSPECT_DATABASE_URL` does not name the database Production\'s `DATABASE_URL` names.',
              '**Missing migrations: versions 1-7, 9-12, 14-16**',
              'Blocks a release: the production database is missing migrations 1-7, 9-12, 14-16.'),
          absent=('Warning', 'Could not read'))
    STUB.database_url = None
    check('encrypted DATABASE_URL without a usable value', inspect(tmp, port, pg), 1, absent=('Warning',), present=(
        'stored as type encrypted and Vercel did not return a usable PostgreSQL URL',
        'Could not read: database (Production DATABASE_URL is not readable through the Vercel API).'))
    STUB.database_url = url

    sql('DELETE FROM _sqlx_migrations WHERE version = 16')
    sql('ALTER TABLE wilder_packs_autobuy_runs DROP COLUMN wild_spent')
    sql('UPDATE _sqlx_migrations SET success = false WHERE version = 15')
    sql("UPDATE _sqlx_migrations SET checksum = decode('00', 'hex') WHERE version = 3")
    sql("INSERT INTO _sqlx_migrations VALUES (8, 'gone', now(), true, decode('00', 'hex'), 1)")
    check('missing, failed, changed and extra migrations', inspect(tmp, port, pg), 1, present=(
        'Applied successfully: versions 1-12, 14 (13)', '**Recorded as failed:** versions 15',
        'checksum differs): versions 3.', 'no file in this checkout: versions 8.',
        'Newest applied: version 14,', 'Worth a look: migrations 3 were applied from files that have since changed',
        'Missing from version 16 (`0016_wilder_wild_spent.sql`): `wilder_packs_autobuy_runs.wild_spent`',
        '**Missing migrations: versions 15-16**',
        'Blocks a release: the production database is missing migrations 15-16.',
    ))

    sql('DROP TABLE _sqlx_migrations')
    check('no sqlx record', inspect(tmp, port, pg), 1, present=(
        '**The database has no `_sqlx_migrations` table:**', '**Missing migrations: versions 1-7, 9-12, 14-16**'))

    STUB.database_url = url.replace('/postgres?', '/no_such_database?')
    check('unreachable database', inspect(tmp, port, pg), 1, present=(
        '**Not read:** the read-only query failed: the named database does not exist',
        'Could not read: database (the read-only query did not complete).'))

    STUB.database_type, STUB.database_targets = 'sensitive', ['production']
    check('sensitive DATABASE_URL, INSPECT_DATABASE_URL unreachable',
          inspect(tmp, port, pg, INSPECT_DATABASE_URL=STUB.database_url), 1, absent=('Warning',), present=(
              'stored as type sensitive', 'The migration check uses the `INSPECT_DATABASE_URL` secret instead.',
              '**Not read:** the read-only query failed: the named database does not exist',
              'Could not read: database (the read-only query did not complete).'))

    STUB.root_directory = 'crates/z-billing-service'
    check('subdirectory Root Directory', inspect(tmp, port, pg), 1, present=(
        'Root Directory: `crates/z-billing-service`', 'the root `vercel.json` is **not** read',
        'That directory has no `vercel.json` in this checkout',
        'Blocks a release: Root Directory is not the repository root'))

    stopped = ('**Result: stopped.**',)
    later = ('## Project settings', '## Deployments', '## Database migrations')
    check('wrong token', inspect(tmp, port, pg, VERCEL_TOKEN=canary('tok')), 1, absent=later, present=(
        '`VERCEL_TOKEN`: **not accepted**: `GET /v2/user` answered 403 (forbidden, invalidToken)', *stopped))
    check('wrong team ID', inspect(tmp, port, pg, VERCEL_ORG_ID=canary('team_')), 1, absent=later, present=(
        '`VERCEL_TOKEN`: accepted', '`VERCEL_ORG_ID`: **not usable**: `GET /v2/teams/{team}` answered 404 (not_found)',
        '`VERCEL_PROJECT_ID`: **not usable**: `GET /v9/projects/{project}` answered 403 (forbidden)', *stopped))
    check('wrong project ID', inspect(tmp, port, pg, VERCEL_PROJECT_ID=canary('prj_')), 1, absent=later, present=(
        '`VERCEL_ORG_ID`: a team this token can read',
        '`VERCEL_PROJECT_ID`: **not usable**: `GET /v9/projects/{project}` answered 404 (not_found)', *stopped))
    check('missing secret', inspect(tmp, port, pg, VERCEL_TOKEN=''), 1, absent=later, present=(
        '`VERCEL_TOKEN` is empty or not set',))
    check('secret pasted with a line break', inspect(tmp, port, pg, VERCEL_PROJECT_ID=PROJECT + '\n'), 1, present=(
        '`VERCEL_PROJECT_ID` has leading or trailing whitespace', '`VERCEL_PROJECT_ID`: found',
        'Blocks a release: `VERCEL_PROJECT_ID` has leading or trailing whitespace'))
    release = ('--confirm-release', 'https://' + PLANTED['deployment-url'])
    STUB.reset()
    check('release confirmed', inspect(tmp, port, pg, *release, GITHUB_SHA='a' * 40), 0, absent=later, present=(
        'The production host is aliased to the new deployment dpl_SERVINGa: READY, target production, commit `aaaaaaa`',))
    check('release of another commit', inspect(tmp, port, pg, *release, GITHUB_SHA='d' * 40), 1, present=(
        "**Not confirmed:** the new deployment records commit `aaaaaaa`, not this run's `ddddddd`",))
    STUB.alias = 'dpl_ERRORxyz' + 'e5F6' * 6
    check('domain not assigned', inspect(tmp, port, pg, *release, GITHUB_SHA='a' * 40), 1, present=(
        '**Not confirmed:** the production host still points at deployment dpl_ERRORxyz, not the new dpl_SERVINGa',
        'Instant Rollback'))
    check('release check without a deployment URL', inspect(tmp, port, pg, '--confirm-release', 'https://example.com',
                                                           GITHUB_SHA='a' * 40), 1, absent=later)
    check('non-loopback API base is refused',
          inspect(tmp, port, pg, VERCEL_API_BASE='http://example.invalid'), 1, absent=('## Credentials',))


def main():
    os.umask(0o077)
    os.environ.clear()
    os.environ.update(PATH='/usr/bin:/bin', LC_ALL='C')
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix='inspect-vercel-', dir='/tmp') as directory:
        tmp = Path(directory)
        os.environ['HOME'] = directory
        try:
            with postgres(tmp) as (url, sql, pg):
                cases(tmp, server.server_address[1], url, sql, pg)
        finally:
            server.shutdown()
    print('PASS: reports, exit statuses, GET-only requests and no planted value in any output')


if __name__ == '__main__':
    main()
