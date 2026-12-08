#!/usr/bin/env python3
"""Read-only inspection of the Vercel production project and its database.

Run by .github/workflows/vercel-inspect.yml with the environment's secrets:

    VERCEL_TOKEN=... VERCEL_ORG_ID=... VERCEL_PROJECT_ID=... \\
    VERCEL_PRODUCTION_URL=https://<host> scripts/inspect-vercel-production.py

It answers three questions before a production release:
1. Which deployments does the project have (target, state, commit, time)?
2. How is the project set up (Git connection, Root Directory), and is the
   root vercel.json's `git.deploymentEnabled: false` the setting in effect?
3. Which migrations has the production database applied?

It also reports which deployment serves the production domain and, when
`/health` fails, the cause it can recognise in the function's runtime log.

Rules this script keeps, because the repository and its run logs are public:
- Read-only. Every Vercel API call is a GET (`http_get` is the only network
  helper and sends no other method). The database is read inside
  `BEGIN TRANSACTION READ ONLY` and rolled back.
- Nothing from outside is echoed. A value from Vercel, the function's log or
  the database reaches the report only as one of: a word from a fixed list
  (`word`), a yes/no, a count, a time, a number checked for its range, a
  commit SHA or deployment ID checked for its format, or a name that also
  exists in this checkout. Anything else is reported as "other" or "not
  shown". Response bodies, log lines, error messages, URLs, domain names,
  commands and variable values are never printed.
- The database URL lives only in this process's memory and in the environment
  of the `psql` child. As a second line of defence every printed line passes
  through `scrub`, which removes the token, both IDs and the database URL and
  its parts.

The database is reached through the optional `INSPECT_DATABASE_URL` (a
read-only URL kept as a GitHub secret) when it is set, else through the
Production `DATABASE_URL` the Vercel API returns. A Sensitive `DATABASE_URL`
is write-only in Vercel; with no `INSPECT_DATABASE_URL` the migration check
is then skipped with a warning, not a failure.

Exit status: 0 when every check that could run passed: the credentials work,
a READY deployment serves the production host, `/health` answers 200 with
status ok, every section could be read, and, when the database could be
reached, all expected migrations are applied. 1 otherwise. The report goes to
stdout and, under GitHub Actions, to the job summary. Tested by
scripts/test-inspect-vercel-production.py.

With `--confirm-release https://<deployment>.vercel.app` (and GITHUB_SHA set)
it does one thing instead, for the release job in .github/workflows/ci.yml:
it checks, with the same GET-only client and output rules, that the new
deployment is READY, was built from that commit and is the one the production
host points at. Exit status 0 only then.
"""
import collections
import datetime
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import threading
import time
from urllib.parse import parse_qsl, quote, unquote, urlencode, urlsplit

ROOT = Path(__file__).resolve().parents[1]
MIGRATIONS = ROOT / 'crates/z-billing-store/migrations'
REPOSITORY = 'cypher-asi/zpay'
MAX_BODY = 32 * 1024 * 1024
ROOT_DIRECTORIES = (None, '', '.', './')
# Project names that say nothing new; any other name is not shown.
PROJECT_NAMES = ('zpay', 'z-pay', 'z-billing', 'zbilling', 'zpay-billing')
# Variables that could hold a database setting under another name.
DATABASE_NAMES = (
    'DATABASE_URL', 'DATABASE_URL_UNPOOLED', 'POSTGRES_URL', 'POSTGRES_PRISMA_URL', 'POSTGRES_URL_NON_POOLING',
    'POSTGRES_URL_NO_SSL', 'POSTGRES_HOST', 'POSTGRES_USER', 'POSTGRES_PASSWORD', 'POSTGRES_DATABASE',
    'PGHOST', 'PGHOST_UNPOOLED', 'PGUSER', 'PGPASSWORD', 'PGDATABASE', 'NEON_PROJECT_ID')
API_ERRORS = (
    'forbidden', 'not_found', 'unauthorized', 'not_authorized', 'bad_request', 'invalid_token', 'missing_scope',
    'team_unauthorized', 'team_not_found', 'project_not_found', 'deployment_not_found', 'env_not_found',
    'insufficient_permissions', 'rate_limited', 'internal_server_error', 'method_not_allowed', 'payment_required')
EDGE_ERRORS = (
    'FUNCTION_INVOCATION_FAILED', 'FUNCTION_INVOCATION_TIMEOUT', 'INTERNAL_FUNCTION_INVOCATION_FAILED',
    'NO_RESPONSE_FROM_FUNCTION', 'FUNCTION_THROTTLED', 'FUNCTION_PAYLOAD_TOO_LARGE', 'DEPLOYMENT_NOT_FOUND',
    'DEPLOYMENT_DISABLED', 'DEPLOYMENT_PAUSED', 'DEPLOYMENT_BLOCKED', 'DEPLOYMENT_DELETED', 'NOT_FOUND',
    'RESOURCE_NOT_FOUND', 'ROUTER_CANNOT_MATCH', 'DNS_HOSTNAME_NOT_FOUND', 'INTERNAL_SERVER_ERROR',
    'MIDDLEWARE_INVOCATION_FAILED', 'INVALID_REQUEST_METHOD', 'BODY_NOT_A_STRING_FROM_FUNCTION')
FRAMEWORKS = ('axum', 'actix-web', 'rocket', 'rust', 'hono', 'express', 'fastify', 'nextjs', 'vite', 'services')
STATES = ('BUILDING', 'ERROR', 'INITIALIZING', 'QUEUED', 'READY', 'CANCELED', 'BLOCKED', 'DELETED')
SUBSTATES = ('STAGED', 'PROMOTED', 'ROLLING')
SOURCES = ('git', 'cli', 'redeploy', 'import', 'api-trigger-git-deploy', 'v0-web', 'clone/repo', 'import/repo')
VARIABLE_TYPES = ('plain', 'encrypted', 'sensitive', 'secret', 'system')
TARGETS = ('production', 'preview', 'development')

STARTUP_VARIABLES = ('DATABASE_URL', 'ZPAY_API_KEY', 'STRIPE_API_KEY', 'STRIPE_WEBHOOK_SECRET')
# Older names the code still reads when the current one is unset.
DEPRECATED_NAMES = {'ZPAY_API_KEY': 'SERVICE_API_KEY'}

_project_variables = set()   # names of the project's variables, for comparing with a deployment's
_secrets = set()
_blocking = []   # findings that make a release unsafe
_unread = []     # sections that could not be read
_notes = []      # findings worth a look that do not stop a release by themselves
_warnings = []   # checks that were expected not to run; shown, but the run stays green
DATABASE_SKIPPED = 'database not checked (sensitive variable)'


def protect(value, minimum=4):
    """Register a value `scrub` must never let through."""
    if isinstance(value, str) and len(value) >= minimum:
        _secrets.add(value)


def scrub(text):
    for secret in sorted(_secrets, key=len, reverse=True):
        text = text.replace(secret, '[redacted]')
    return text


def out(line=''):
    """Print one report line, scrubbed, to stdout and the job summary."""
    line = scrub(line)
    print(line, flush=True)
    summary = os.environ.get('GITHUB_STEP_SUMMARY')
    if summary:
        with open(summary, 'a', encoding='utf-8') as handle:
            handle.write(line + '\n')


def word(value, allowed, other='other', unset='not set'):
    """Return `value` only when it is one of the fixed words in `allowed`."""
    if value is None or value == '':
        return unset
    return value if isinstance(value, str) and value in allowed else other


def yes(value):
    return 'yes' if value is True else 'no' if value in (False, None) else 'other'


def when(millis):
    if isinstance(millis, bool) or not isinstance(millis, (int, float)) or not 0 < millis < 4e12:
        return 'unknown'
    stamp = datetime.datetime.fromtimestamp(millis / 1000, datetime.timezone.utc)
    return stamp.strftime('%Y-%m-%d %H:%MZ')


def short(identifier):
    """A deployment ID, shortened, and only when it has a deployment ID's form."""
    if isinstance(identifier, str) and re.fullmatch(r'dpl_[A-Za-z0-9]{16,40}', identifier):
        return identifier[:12]
    return 'none' if identifier in (None, '') else 'unknown'


def commit(sha):
    """A commit SHA's first seven characters, only when it is a full hex SHA."""
    return sha[:7] if isinstance(sha, str) and re.fullmatch(r'[0-9a-f]{40}', sha) else 'unknown'


def branch(ref):
    """Branch names are grouped, not echoed."""
    if not isinstance(ref, str) or not ref:
        return 'unknown'
    if ref == 'main':
        return 'main'
    for prefix in ('aura/', 'codex/'):
        if ref.startswith(prefix):
            return prefix + '...'
    return 'another branch'


def as_dict(value):
    return value if isinstance(value, dict) else {}


def as_list(value):
    return value if isinstance(value, list) else []


def http_get(base, path, headers, timeout=30):
    """The only network helper: one GET, no redirects, no other method.

    Returns (status, lower-cased headers, body); status 0 when the request
    could not be made.
    """
    parts = urlsplit(base)
    make = http.client.HTTPSConnection if parts.scheme == 'https' else http.client.HTTPConnection
    conn = make(parts.hostname, parts.port, timeout=timeout)
    try:
        conn.request('GET', path, headers=headers)
        response = conn.getresponse()
        body = response.read(MAX_BODY)
        return response.status, {k.lower(): v for k, v in response.getheaders()}, body
    except (OSError, http.client.HTTPException):
        return 0, {}, b''
    finally:
        conn.close()


Result = collections.namedtuple('Result', 'ok status data code label')


class Api:
    """GET-only Vercel REST client. `label` names the endpoint without IDs."""

    def __init__(self, base, token, team):
        self.base, self.team = base, team
        self.headers = {'Authorization': f'Bearer {token}', 'Accept': 'application/json',
                        'User-Agent': 'zpay-inspect-readonly'}

    def path(self, template, query=None, **ids):
        query = dict(query or {})
        if self.team.startswith('team_'):
            query['teamId'] = self.team
        path = template.format(**{k: quote(v, safe='') for k, v in ids.items()})
        return path + ('?' + urlencode(query) if query else '')

    def get(self, template, query=None, **ids):
        status, _, body = http_get(self.base, self.path(template, query, **ids), self.headers)
        label = f'`GET {template}`'
        if status == 0:
            return Result(False, 0, {}, 'no response', label)
        try:
            data = json.loads(body)
        except ValueError:
            data = None
        error = as_dict(as_dict(data).get('error'))
        code = word(error.get('code'), API_ERRORS, 'a code this script does not list', 'no error code')
        if error.get('invalidToken') is True:
            code += ', invalidToken'
        return Result(status == 200 and isinstance(data, dict), status, as_dict(data), code, label)


def failed(result):
    """Describe a failed call: endpoint template, status and Vercel's error code."""
    status = result.status if 100 <= result.status <= 599 else 'nothing'
    return f'{result.label} answered {status} ({result.code})'


def setting(name):
    raw = os.environ.get(name, '')
    value = raw.strip()
    if not value:
        out(f'- `{name}` is empty or not set on the environment.')
    elif value != raw:
        out(f'- `{name}` has leading or trailing whitespace (a pasted line break, usually). This run '
            'ignores it; the deploy job passes the value as it is.')
        _blocking.append(f'`{name}` has leading or trailing whitespace on the environment')
    return value


def check_credentials(api, org_id, project_id):
    """Test each secret on its own so a failure names the one that is wrong.

    A restricted token may read the project but neither its own user nor the
    team record. That is a working token: the project's owner then confirms
    `VERCEL_ORG_ID`, and the Vercel CLI's `deploy` command has a fallback for
    the refused team lookup (403 `team_unauthorized`).
    """
    out('## Credentials')
    user = api.get('/v2/user')
    user_id = as_dict(user.data.get('user')).get('id') if user.ok else None
    protect(user_id)
    team = api.get('/v2/teams/{team}', team=org_id) if org_id.startswith('team_') else None
    project = api.get('/v9/projects/{project}', {'rollbackInfo': 'true'}, project=project_id)
    readable = project.ok and isinstance(project.data.get('id'), str)
    owned = readable and project.data.get('accountId') == org_id
    if user.ok:
        out('- `VERCEL_TOKEN`: accepted.')
    elif readable:
        out(f'- `VERCEL_TOKEN`: accepted for this project, and restricted: {failed(user)}, so it cannot '
            'read its own user. Whether it may create a deployment is shown by the release job, not here.')
    else:
        out(f'- `VERCEL_TOKEN`: **not accepted**: {failed(user)}.')
        if user.status in (0, 401) or 'invalidToken' in user.code:
            return None
    if team is not None and team.ok:
        out('- `VERCEL_ORG_ID`: a team this token can read.')
    elif team is None and user_id and org_id == user_id:
        out('- `VERCEL_ORG_ID`: the token owner\'s personal account (not a team).')
    elif owned:
        out('- `VERCEL_ORG_ID`: confirmed, it is the owner of the project.'
            + (f' The token may not read the team record itself ({failed(team)}); the Vercel CLI\'s '
               '`deploy` command works without that lookup.' if team is not None else ''))
    elif team is not None:
        out(f'- `VERCEL_ORG_ID`: **not usable**: {failed(team)}. Either the ID is not '
            'this team\'s ID or the token is not scoped to the team.')
    else:
        out('- `VERCEL_ORG_ID`: **suspect**: it has no `team_` prefix and is not the '
            'token owner\'s account ID.')
    if not readable:
        out(f'- `VERCEL_PROJECT_ID`: **not usable**: {failed(project)}. With a valid token '
            'and team, 404 means no such project in that team; 403 means the token may not read it.')
        return None
    protect(project.data.get('id'))
    protect(project.data.get('accountId'))
    note = '' if project_id.startswith('prj_') else \
        ' The value is not a `prj_` ID; the API resolved it as a project name.'
    if not owned:
        _blocking.append('the project\'s owner is not the account in `VERCEL_ORG_ID`')
    name = word(project.data.get('name'), PROJECT_NAMES, 'a name this script does not list (not shown)')
    out(f'- `VERCEL_PROJECT_ID`: found, project name: {name}; its owner '
        f'{"matches" if owned else "**does not match**"} `VERCEL_ORG_ID`.{note}')
    return project.data


def checkout_path(value, directory):
    """Return `value` in the repository's own spelling when it names a path inside this checkout.

    A path from outside is printed only in this normalised form and only when
    it exists here without symlinks, so the text shown is a name the public
    repository already contains.
    """
    if not isinstance(value, str) or not re.fullmatch(r'[A-Za-z0-9_./-]{1,120}', value) or value.startswith('/'):
        return None
    parts = [part for part in value.split('/') if part not in ('', '.')]
    if not parts or '..' in parts:
        return None
    path = ROOT.joinpath(*parts)
    try:
        real = path.resolve(strict=True) == ROOT.resolve() / Path(*parts)
    except OSError:
        return None
    return '/'.join(parts) if real and (path.is_dir() if directory else path.is_file()) else None


def checkout_directory(root):
    return checkout_path(root, directory=True)


def root_directory(root):
    if root in ROOT_DIRECTORIES:
        return 'repository root'
    known = checkout_directory(root)
    return f'`{known}`' if known else 'a subdirectory that is not in this checkout (not shown)'


def report_settings(project):
    out()
    out('## Project settings')
    root = project.get('rootDirectory')
    at_root = root in ROOT_DIRECTORIES
    link = as_dict(project.get('link'))
    out(f'- Root Directory: {root_directory(root)}')
    node = project.get('nodeVersion')
    node = node if isinstance(node, str) and re.fullmatch(r'[1-3][0-9]\.x', node) else 'other'
    out(f'- Framework preset: {word(project.get("framework"), FRAMEWORKS, "another preset", "none")}; Node.js {node}')
    for label, key in (('Build command', 'buildCommand'), ('Install command', 'installCommand'),
                       ('Output directory', 'outputDirectory')):
        out(f'- {label} override: {"not set" if project.get(key) in (None, "") else "set (not shown)"}')
    ignore = word(project.get('commandForIgnoringBuildStep'), ('exit 0', 'exit 1'), 'a custom command (not shown)')
    out(f'- Ignored Build Step command: {ignore}'
        + {'exit 0': ' (never build)', 'exit 1': ' (always build)'}.get(ignore, ''))
    if link:
        same = f'{link.get("org")}/{link.get("repo")}' == REPOSITORY
        out(f'- Git connection: {word(link.get("type"), ("github", "gitlab", "bitbucket"))}, '
            + (f'`{REPOSITORY}`' if same else '**another repository** (not shown)')
            + f', production branch: {branch(link.get("productionBranch"))}, connected {when(link.get("createdAt"))}')
        out(f'- Deploy hooks: {len(as_list(link.get("deployHooks")))} (URLs not shown)')
    else:
        out('- Git connection: none')
    create = as_dict(project.get('gitProviderOptions')).get('createDeployments')
    out(f'- Git provider option `createDeployments`: {word(create, ("enabled", "disabled"))}')
    out(f'- Production domains assigned automatically: {yes(project.get("autoAssignCustomDomains"))}')
    protection = project.get('ssoProtection')
    kinds = ('all', 'preview', 'prod_deployment_urls_and_all_previews', 'all_except_custom_domains')
    out('- Vercel Authentication: '
        + (word(protection.get('deploymentType'), kinds) if isinstance(protection, dict) else 'off')
        + '; password protection: ' + ('on' if project.get('passwordProtection') else 'off'))
    out(f'- Project paused: {yes(project.get("paused"))}')
    request = as_dict(project.get('lastAliasRequest'))
    if request:
        statuses = ('succeeded', 'failed', 'skipped', 'pending', 'in-progress')
        out(f'- Last promote or rollback: {word(request.get("type"), ("promote", "rollback"))}, '
            f'{word(request.get("jobStatus"), statuses)}, {when(request.get("requestedAt"))}, '
            f'to {short(request.get("toDeploymentId"))}')
    else:
        out('- Last promote or rollback: none recorded')
    out()
    if not link:
        out('**`git.deploymentEnabled`:** the project has no Git connection, so Vercel cannot '
            'deploy on a push whatever `vercel.json` says.')
    elif at_root:
        out('**`git.deploymentEnabled`:** the project is connected to Git and its Root Directory '
            'is the repository root, so the root `vercel.json` is the file Vercel reads and '
            '`"deploymentEnabled": false` applies to every commit that contains it.')
    else:
        known = checkout_directory(root)
        inner = bool(known) and (ROOT / known / 'vercel.json').is_file()
        out('**`git.deploymentEnabled`:** the project is connected to Git and its Root Directory '
            'is a subdirectory, so the root `vercel.json` is **not** read. '
            + ('That directory has its own `vercel.json` in this checkout.' if inner else
               'That directory has no `vercel.json` in this checkout, so only the dashboard '
               'settings above keep Git pushes from deploying.'))
    if not at_root:
        _blocking.append('Root Directory is not the repository root: `vercel deploy --prebuilt` '
                         'would look for `.vercel/output` in the subdirectory')


def commit_of(deployment):
    """Return (full SHA or '', branch) of a deployment record."""
    meta, source = as_dict(deployment.get('meta')), as_dict(deployment.get('gitSource'))
    sha = meta.get('githubCommitSha') or source.get('sha')
    return (sha if isinstance(sha, str) else ''), meta.get('githubCommitRef') or source.get('ref')


def state_of(deployment):
    state = word(deployment.get('readyState') or deployment.get('state'), STATES, unset='unknown')
    substate = deployment.get('readySubstate')
    return f'{state} ({word(substate, SUBSTATES)})' if substate else state


def target_of(deployment):
    return word(deployment.get('target'), TARGETS, 'a custom environment', 'preview')


def created_of(deployment):
    created = deployment.get('created') or deployment.get('createdAt')
    return created if isinstance(created, (int, float)) and not isinstance(created, bool) else 0


def row(deployment):
    sha, ref = commit_of(deployment)
    return (f'| {when(created_of(deployment))} | {short(deployment.get("uid") or deployment.get("id"))} '
            f'| {target_of(deployment)} | {state_of(deployment)} '
            f'| {word(deployment.get("source"), SOURCES, unset="unknown")} | {commit(sha)} | {branch(ref)} |')


def report_deployments(api, project_id):
    out()
    out('## Deployments')
    listing = api.get('/v7/deployments', {'projectId': project_id, 'limit': '100'})
    if not listing.ok or not isinstance(listing.data.get('deployments'), list):
        out(f'- Could not list deployments: {failed(listing)}.')
        _unread.append('deployments')
        return []
    deployments = [d for d in as_list(listing.data.get('deployments')) if isinstance(d, dict)]
    production = [d for d in deployments if d.get('target') == 'production']
    states = collections.Counter(state_of(d).split(' ')[0] for d in production)
    counted = ', '.join(f'{state} {count}' for state, count in sorted(states.items())) or 'none'
    out(f'- Newest {len(deployments)} deployments read; {len(production)} target Production ({counted}); '
        f'{len(deployments) - len(production)} do not.')
    ready = [d for d in production if (d.get('readyState') or d.get('state')) == 'READY']
    if ready:
        out(f'- **A Production deployment that built successfully exists.** Newest: '
            f'{short(ready[0].get("uid"))}, commit `{commit(commit_of(ready[0])[0])}`, '
            f'{when(created_of(ready[0]))}; {len(ready)} in total.')
    else:
        out('- No Production deployment in state READY.')
    by_git = [d for d in deployments if d.get('source') == 'git']
    if by_git:
        sha, ref = commit_of(by_git[0])
        out(f'- Newest deployment created by Vercel\'s Git integration: {when(created_of(by_git[0]))}, '
            f'{target_of(by_git[0])}, branch {branch(ref)}, commit `{commit(sha)}`.')
    else:
        out('- No deployment in this list was created by Vercel\'s Git integration.')
    header = ['', '| Created (UTC) | ID | Target | State | Source | Commit | Branch |',
              '|---|---|---|---|---|---|---|']
    for title, rows in (('Production, newest 20', production[:20]),
                        ('Not Production, newest 10', [d for d in deployments if d.get('target') != 'production'][:10])):
        if rows:
            out()
            out(f'**{title}**')
            for line in header:
                out(line)
            for deployment in rows:
                out(row(deployment))
    report_main_commits(deployments)
    return deployments


def report_main_commits(deployments):
    """Line up recent main commits with deployments: shows when Git deploys stopped."""
    try:
        log = subprocess.run(['git', '-C', str(ROOT), 'log', '--first-parent', '-n', '20', '--format=%H %ct'],
                             capture_output=True, text=True, timeout=20, check=True).stdout.split('\n')
    except (OSError, subprocess.SubprocessError):
        return
    by_sha = collections.defaultdict(list)
    for deployment in deployments:
        by_sha[commit_of(deployment)[0]].append(deployment)
    out()
    out('**This checkout\'s newest commits and their deployments**')
    out()
    out('| Commit | Committed (UTC) | Deployments |')
    out('|---|---|---|')
    for line in log:
        match = re.fullmatch(r'([0-9a-f]{40}) (\d{9,11})', line)
        if not match:
            continue
        found = '; '.join(f'{target_of(d)} {state_of(d)} via {word(d.get("source"), SOURCES, unset="unknown")}'
                          for d in by_sha.get(match.group(1), [])) or 'none'
        out(f'| `{commit(match.group(1))}` | {when(int(match.group(2)) * 1000)} | {found} |')


def report_domain(api, project, production_url, deployments):
    """Find the deployment that serves the production host. Returns its ID."""
    out()
    out('## What serves the production domain')
    host = urlsplit(production_url).hostname or ''
    name = '`VERCEL_PRODUCTION_URL`\'s host'
    domains = api.get('/v9/projects/{project}/domains', {'limit': '100'}, project=project['id'])
    if domains.ok:
        names = [d for d in as_list(domains.data.get('domains')) if isinstance(d, dict)]
        mine = [d for d in names if d.get('name') == host]
        out(f'- The project has {len(names)} domains (names not shown); '
            f'{sum(1 for d in names if d.get("verified") is not True)} unverified, '
            f'{sum(1 for d in names if d.get("redirect"))} redirecting.')
        if mine:
            out(f'- {name} is a domain of this project: verified {yes(mine[0].get("verified"))}, '
                f'redirects elsewhere {yes(bool(mine[0].get("redirect")))}.')
        else:
            out(f'- {name} is **not** a domain of this project.')
    else:
        out(f'- Could not list project domains: {failed(domains)}.')
        _unread.append('project domains')
    target = as_dict(as_dict(project.get('targets')).get('production'))
    if target:
        out(f'- Project\'s current production deployment: {short(target.get("id"))}, '
            f'{state_of(target)}, commit `{commit(commit_of(target)[0])}`, {when(created_of(target))}')
    else:
        out('- Project has no current production deployment.')
    alias = api.get('/v4/aliases/{host}', host=host)
    serving = alias.data.get('deploymentId') or as_dict(alias.data.get('deployment')).get('id')
    title = 'Serving deployment'
    if alias.ok and isinstance(serving, str) and serving:
        if alias.data.get('projectId') != project['id']:
            out(f'- {name} is aliased to a deployment of **another project**; it is not inspected further.')
            _unread.append('the deployment serving the production host (it belongs to another project)')
            return None
        out(f'- {name} is aliased to deployment {short(serving)}, which belongs to this project.')
    else:
        out(f'- **Not confirmed which deployment serves {name}:** no alias record with a deployment '
            f'({failed(alias) if not alias.ok else "the record names none"}). What follows describes the '
            'project\'s current production deployment, which is the usual one.')
        _notes.append('the deployment behind the production host was taken from the project record, not its alias')
        serving = target.get('id') if isinstance(target.get('id'), str) else None
        title = 'Project\'s current production deployment'
    if not serving:
        out('- **No deployment serves the production domain.**')
        _blocking.append('no deployment was found serving the production domain')
        return None
    detail = api.get('/v13/deployments/{deployment}', deployment=serving)
    if not detail.ok:
        out(f'- Could not read that deployment: {failed(detail)}.')
        _unread.append('the deployment serving the production host')
        return serving
    data = detail.data
    sha, ref = commit_of(data)
    out(f'- {title}: {state_of(data)}, target {target_of(data)}, '
        f'source {word(data.get("source"), SOURCES, unset="unknown")}, commit `{commit(sha)}` on {branch(ref)}, '
        f'created {when(created_of(data))}')
    if (data.get('readyState') or data.get('state')) != 'READY':
        _blocking.append(f'the deployment serving the production domain is {state_of(data)}, not READY')
    settings = as_dict(data.get('projectSettings'))
    if 'rootDirectory' in settings:
        out(f'- Root Directory when it was built: {root_directory(settings.get("rootDirectory"))}')
    names = data.get('env')
    if isinstance(names, list) and all(isinstance(name, str) for name in names):
        # Printed names are this script's own constants, never the response's text.
        has = [used for used in (name_in_use(name, names) for name in STARTUP_VARIABLES) if used]
        lacks = [name for name in STARTUP_VARIABLES if not name_in_use(name, names)]
        out(f'- It was created with {len(names)} environment variable names, {len(_project_variables & set(names))} '
            f'of them among the project\'s {len(_project_variables)} today. Has: '
            + (', '.join(f'`{name}`' for name in has) or 'none of the names checked')
            + '. Does not have: ' + (', '.join(f'`{name}`' for name in lacks) or 'none') + '.')
    else:
        out('- The record does not list its environment variable names in a form this script reads.')
    newer = [d for d in deployments if d.get('target') == 'production' and created_of(d) > created_of(data)]
    if newer:
        out(f'- {len(newer)} newer Production deployment(s) exist that do not serve the domain.')
    return serving


def get_health(production_url):
    """GET /health on the production host. No Authorization header is sent there."""
    status, headers, body = http_get(production_url, '/health', {'User-Agent': 'zpay-inspect-readonly'}, timeout=20)
    try:
        answer = as_dict(json.loads(body)).get('status') if status == 200 else None
    except ValueError:
        answer = None
    return status, headers.get('x-vercel-error'), answer


# Signatures of known failures in a function log line. Lines are matched, never
# printed, and only these fixed labels reach the report.
CAUSES = (
    (r'requires DATABASE_URL|DATABASE_URL is required', '`DATABASE_URL` is not set for the function'),
    (r'error returned from database', 'the database returned an error'),
    (r'error communicating with database', 'the connection to the database broke'),
    (r'while executing migration|previously applied but|VersionMismatch|VersionMissing',
     'a migration failed or does not match its record'),
    (r'cannot reach PostgreSQL', 'the function could not connect to PostgreSQL at startup'),
    (r'password authentication failed|28P01', 'PostgreSQL rejected the user or password'),
    (r'PoolTimedOut|pool timed out|timed out|TimedOut', 'a connection or request timed out'),
    (r'failed to lookup address|Name or service not known|dns error', 'the database host name did not resolve'),
    (r'ConnectionRefused|Connection refused', 'the database refused the connection'),
    (r'certificate|Tls\(|tls handshake|InvalidCertificate', 'TLS to the database failed'),
    (r'endpoint is disabled|endpoint.{0,40}not found|compute.{0,40}(suspend|quota)',
     'the database endpoint is disabled or missing'),
    (r'too many connections|remaining connection slots', 'the database has no free connections'),
    (r'database .{0,80} does not exist|3D000', 'the named database does not exist'),
    (r'relation .{0,80} does not exist|42P01', 'a table is missing (migrations not applied)'),
    (r'_sqlx_migrations|migration', 'the log mentions migrations'),
    (r'GLIBC_[0-9.]+.{0,20}not found', 'the binary needs a newer glibc than the runtime has'),
    (r'error while loading shared libraries', 'a shared library is missing in the runtime'),
    (r'Exec format error|cannot execute binary', 'the executable is not runnable on the runtime'),
    (r'No such file or directory', 'a file the function needs is missing'),
    (r'panicked at', 'the function panicked'),
    (r'Task timed out|FUNCTION_INVOCATION_TIMEOUT', 'the invocation timed out'),
    (r'Runtime exited|exit status|Runtime\.ExitError', 'the function process exited'),
    (r'signal: killed|SIGKILL', 'the function process was killed'),
    (r'signal: aborted|SIGABRT', 'the function process aborted'),
    (r'segmentation|SIGSEGV', 'the function process crashed with a segmentation fault'),
    (r'out of memory|OOM|memory limit', 'the function ran out of memory'),
    (r'address already in use|AddrInUse', 'the function could not bind its port'),
)
# Rust error type and variant names worth showing. A word in a log line is
# reported only when it is exactly one of these; the report prints this list's
# own spelling, never text taken from the line.
RUST_NAMES = frozenset((
    'Database', 'PgDatabaseError', 'Io', 'Tls', 'Protocol', 'Configuration', 'PoolTimedOut', 'PoolClosed',
    'WorkerCrashed', 'Os', 'Custom', 'Migrate', 'Decode', 'ColumnNotFound', 'RowNotFound', 'ConnectionRefused',
    'ConnectionReset', 'ConnectionAborted', 'TimedOut', 'NotFound', 'PermissionDenied', 'AddrInUse',
    'BrokenPipe', 'UnexpectedEof', 'InvalidInput', 'InvalidData', 'InvalidCertificate', 'UnknownIssuer',
    'NotValidForName', 'HandshakeFailure', 'AlertReceived'))
# Progress messages of the service binary (crates/z-billing-service/src/main.rs), which
# older deployments ran as the function: they show how far startup got.
STAGES = (
    (r'Starting zpay Service', 'stage: service binary started'),
    (r'database="?postgresql', 'stage: configuration loaded with `DATABASE_URL` set'),
    (r'database="?rocksdb', 'stage: configuration loaded without `DATABASE_URL`'),
    (r'Connecting to PostgreSQL', 'stage: connecting to PostgreSQL'),
    (r'Running database migrations', 'stage: running migrations at startup'),
    (r'Migrations complete', 'stage: migrations complete'),
    (r'Router configured', 'stage: router configured'),
    (r'Starting HTTP server', 'stage: starting its own HTTP server'),
)
SQLSTATES = frozenset(('08001', '08004', '08006', '08P01', '28000', '28P01', '3D000', '3F000', '42501',
                       '42P01', '42703', '53300', '57P01', '57P03', 'XX000'))


def classify(message):
    """Return (cause labels, detail labels) for one log line; both are fixed strings."""
    message = re.sub(r'\x1b\[[0-9;]*[A-Za-z]', '', message)   # tracing colours its output
    causes = [label for pattern, label in CAUSES if re.search(pattern, message, re.IGNORECASE)]
    words = set(re.findall(r'[A-Za-z0-9]+', message))
    details = [label for pattern, label in STAGES if re.search(pattern, message)]
    details += [f'Rust type {name}' for name in sorted(RUST_NAMES & words)]
    for number in set(re.findall(r'\bos error ([0-9]{1,3})\b', message)):
        details.append(f'os error {int(number)}')
    details += [f'SQLSTATE {code}' for code in sorted(SQLSTATES & words)]
    for status in re.findall(r'\bexit status ([0-9]{1,3})\b', message):
        if int(status) <= 255:
            details.append(f'exit status {int(status)}')
    for path, line in re.findall(r'panicked at ([A-Za-z0-9_./-]{1,120}):([0-9]{1,6}):[0-9]{1,4}', message):
        inside = checkout_path(path, directory=False)
        details.append(f'panic at {inside}:{int(line)}' if inside else 'panic outside this repository\'s own files')
    return causes, details


def tail_runtime_logs(api, project_id, deployment_id, seconds, poke):
    """Follow the deployment's runtime log while `poke` calls the function."""
    chunks, state = [], {'status': None, 'conn': None}

    def reader():
        parts = urlsplit(api.base)
        make = http.client.HTTPSConnection if parts.scheme == 'https' else http.client.HTTPConnection
        try:
            conn = state['conn'] = make(parts.hostname, parts.port, timeout=seconds + 10)
            # The Vercel CLI reads this stream the same way: JSON lines, new entries only.
            conn.request('GET', api.path('/v1/projects/{project}/deployments/{deployment}/runtime-logs',
                                         {'format': 'lines'}, project=project_id, deployment=deployment_id),
                         headers={**api.headers, 'Accept': 'application/stream+json'})
            response = conn.getresponse()
            state['status'] = response.status
            size = 0
            while response.status == 200 and size < 8 * 1024 * 1024:
                line = response.readline(256 * 1024)
                if not line:
                    break
                size += len(line)
                chunks.append(line)
        except Exception:  # pylint: disable=broad-except
            # Nothing may be printed from here: the exception can quote the request path.
            pass

    thread = threading.Thread(target=reader, daemon=True)
    started = time.monotonic()
    thread.start()
    pokes = []
    for _ in range(3):
        time.sleep(seconds * 0.15)
        pokes.append(poke())
    thread.join(max(0.0, seconds - (time.monotonic() - started)))
    conn = state['conn']
    if thread.is_alive() and conn is not None and conn.sock is not None:
        try:
            conn.sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        thread.join(5)
    entries = []
    for line in list(chunks):
        text = line.decode('utf-8', 'replace').strip()
        text = text[5:].strip() if text.startswith('data:') else text
        try:
            entry = json.loads(text) if text else None
        except ValueError:
            entry = None
        entries += [e for e in (entry if isinstance(entry, list) else [entry])
                    if isinstance(e, dict) and e.get('source') != 'delimiter']
    return state['status'], entries, pokes


def report_health_and_logs(api, project_id, serving, production_url, seconds):
    out()
    out('## Health and runtime log')

    def poke():
        return get_health(production_url)

    if serving:
        status, entries, pokes = tail_runtime_logs(api, project_id, serving, seconds, poke)
    else:
        status, entries, pokes = None, [], [poke()]
    for code, error, answer in pokes:
        if error:
            detail = f', `x-vercel-error: {word(error, EDGE_ERRORS, "a code this script does not list")}`'
        else:
            detail = f', status {word(answer, ("ok",), "not ok")}' if code == 200 else ''
        out(f'- `GET /health` on the production host answered {code if 100 <= code <= 599 else "nothing"}{detail}')
    failing = sum(1 for code, _, answer in pokes if code != 200 or answer != 'ok')
    if failing:
        _blocking.append(f'`GET /health` on the production host did not answer 200 with status ok '
                         f'({failing} of {len(pokes)} requests)')
    if not serving:
        out('- Runtime log not read: no deployment was identified for the domain.')
        return
    if status is None:
        # The stream sends its response only with the first entry: a function that logs nothing stays silent.
        out(f'- Runtime log of the serving deployment: the stream stayed silent for {seconds} seconds, '
            'so the function logged nothing for these requests.')
        return
    if status != 200:
        shown = status if isinstance(status, int) and 100 <= status <= 599 else 'something else'
        out(f'- Runtime log not readable with this token: the log stream answered {shown}.')
        _unread.append('runtime log')
        return
    levels = collections.Counter(word(e.get('level'), ('error', 'warning', 'info', 'debug', 'fatal'), unset='other')
                                 for e in entries)
    codes = collections.Counter(e.get('responseStatusCode') for e in entries
                                if isinstance(e.get('responseStatusCode'), int)
                                and 100 <= e.get('responseStatusCode') <= 599)
    out(f'- Runtime log of the serving deployment: {len(entries)} lines in {seconds} seconds'
        + (' (' + ', '.join(f'{level} {count}' for level, count in sorted(levels.items())) + ')' if entries else '')
        + '. Lines are matched against known failures and never printed.')
    if codes:
        out('- Response status codes in the log: ' + ', '.join(f'{c} x{n}' for c, n in sorted(codes.items())))
    causes, details, unmatched = collections.Counter(), collections.Counter(), 0
    for entry in entries:
        found, more = classify(str(entry.get('message') or ''))
        causes.update(found)
        details.update(more)
        unmatched += not found
    for cause, count in causes.most_common():
        out(f'- Recognised cause: **{cause}** (x{count})')
    if details:
        out('- Recognised details: ' + ', '.join(f'{detail} (x{count})' for detail, count in details.most_common(20)))
    if entries and unmatched:
        out(f'- Lines with no recognised cause: {unmatched} (content not shown).')
    if any(code != 200 for code, _, _ in pokes) and not causes:
        out('- The log gave no recognised cause for the failing health check.')


def code_variables():
    """Names the Rust code reads with env::var: the settings the function can use."""
    names = set()
    for source in [*ROOT.glob('api/*.rs'), *ROOT.glob('crates/*/src/**/*.rs')]:
        names.update(re.findall(r'env::var\(\s*"([A-Z][A-Z0-9_]+)"', source.read_text(errors='replace')))
    return names


def name_in_use(name, names):
    """The name among `names` that supplies setting `name`: itself, else its deprecated name, else None."""
    if name in names:
        return name
    old = DEPRECATED_NAMES.get(name)
    return old if old in names else None


def targets_of(entry):
    target = entry.get('target')
    return [target] if isinstance(target, str) else [t for t in as_list(target) if isinstance(t, str)]


def read_value(api, project_id, entry):
    """Return the decrypted value of one variable, or None when Vercel withholds it."""
    if not isinstance(entry.get('id'), str):
        return None
    result = api.get('/v1/projects/{project}/env/{env}', project=project_id, env=entry['id'])
    value = result.data.get('value') if result.ok else None
    if not isinstance(value, str) or not value:
        return None
    protect(value, minimum=6)
    return value if pg_environment(value) else None


def report_variables(api, project_id, have_inspect_url=False):
    """List the code's variables by name and return the Production DATABASE_URL, if readable.

    `have_inspect_url`: `INSPECT_DATABASE_URL` is set, so an unreadable
    Production value does not stop the migration check.
    """
    out()
    out('## Environment variables')
    listing = api.get('/v10/projects/{project}/env', project=project_id)
    if not listing.ok:
        out(f'- Could not list environment variables: {failed(listing)}.')
        _unread.append('environment variables')
        return None
    entries = [e for e in as_list(listing.data.get('envs')) if isinstance(e, dict) and isinstance(e.get('key'), str)]
    _project_variables.update(e['key'] for e in entries)
    # Names are printed from this list, built from the repository's code, not from the response.
    known = sorted(code_variables() | set(DATABASE_NAMES))
    shown = [(name, e) for name in known for e in entries if e['key'] == name]
    out(f'- {len(entries)} variables; {len(shown)} are read by the code or are common database settings '
        '(names, types and targets only; values are never printed):')
    for name, entry in shown:
        targets = '+'.join(sorted({word(t, TARGETS, 'custom') for t in targets_of(entry)})) or 'no target'
        out(f'  - `{name}`: {word(entry.get("type"), VARIABLE_TYPES)}, {targets}'
            + (', one Git branch only' if entry.get('gitBranch') else ''))
    in_production = {e['key'] for e in entries if 'production' in targets_of(e)}
    missing = [name for name in ('DATABASE_URL', 'ZPAY_API_KEY') if not name_in_use(name, in_production)]
    if missing:
        out('- Not set for Production: ' + ', '.join(f'`{name}`' for name in missing))
    urls = [e for e in entries if e['key'] == 'DATABASE_URL' and not e.get('gitBranch')]
    production = [e for e in urls if 'production' in targets_of(e)]
    preview = [e for e in urls if 'preview' in targets_of(e)]
    if not production:
        out('- **`DATABASE_URL` has no Production value**, so the function cannot start there.')
        _unread.append('database (no Production DATABASE_URL on the project)')
        return None
    value = read_value(api, project_id, production[0])
    if value is None:
        kind = word(production[0].get('type'), VARIABLE_TYPES)
        out(f'- `DATABASE_URL` for Production is stored as type {kind} and Vercel did not return a usable '
            'PostgreSQL URL for it.'
            + (' Sensitive variables are write-only, so no token can read it; that is expected.'
               if kind == 'sensitive' else ''))
        if have_inspect_url:
            out('- The migration check uses the `INSPECT_DATABASE_URL` secret instead.')
        elif kind == 'sensitive':
            out('- The migration check is skipped. Set the GitHub secret `INSPECT_DATABASE_URL` to a read-only '
                'URL of the production database to run it.')
            _warnings.append(DATABASE_SKIPPED)
        else:
            _unread.append('database (Production DATABASE_URL is not readable through the Vercel API)')
    if not preview:
        out('- Preview deployments have no `DATABASE_URL` of their own (branch-specific values aside).')
    elif any(e in production for e in preview):
        out('- **Preview deployments use the same `DATABASE_URL` variable as Production** '
            '(one variable targets both).')
    else:
        other = read_value(api, project_id, preview[0]) if value else None
        if other is None:
            out('- Preview has its own `DATABASE_URL` variable; whether it names the production '
                'database could not be compared.')
        else:
            same = database_identity(other) == database_identity(value)
            out('- Preview has its own `DATABASE_URL` variable, which names '
                + ('**the same host, port and database as Production**.' if same else
                   'a different host, port or database name from Production (not proof of a separate database).'))
    return value


def pg_environment(url):
    """Translate a PostgreSQL URL into libpq environment variables (never argv)."""
    try:
        parts = urlsplit(url)
        port = parts.port
    except ValueError:
        return None
    if parts.scheme not in ('postgres', 'postgresql'):
        return None
    query = dict(parse_qsl(parts.query))
    host = query.get('host') or parts.hostname
    user = unquote(parts.username or '')
    if not host or not user:
        return None
    password = unquote(parts.password or '')
    database = unquote(parts.path.lstrip('/')) or user
    for value in (url, password, parts.password, host, host.split('.')[0], parts.netloc, parts.query):
        protect(value, minimum=4)
    for value in (user, database):
        protect(value, minimum=8)
    local = host.startswith('/') or host in ('localhost', '127.0.0.1', '::1')
    env = {'PGHOST': host, 'PGPORT': str(port or query.get('port') or 5432), 'PGUSER': user,
           'PGDATABASE': database, 'PGCONNECT_TIMEOUT': '20', 'PGAPPNAME': 'zpay-inspect-readonly',
           'PGSSLMODE': query.get('sslmode') or query.get('ssl-mode') or ('prefer' if local else 'require')}
    if password:
        env['PGPASSWORD'] = password
    for key, name in (('options', 'PGOPTIONS'), ('channel_binding', 'PGCHANNELBINDING')):
        if query.get(key):
            env[name] = query[key]
    return env


def database_identity(url):
    env = pg_environment(url) or {}
    # Neon's pooled and direct endpoints are the same database.
    return env.get('PGHOST', '').replace('-pooler.', '.'), env.get('PGPORT'), env.get('PGDATABASE')


# One read-only transaction. Every row starts with a tag and holds only values
# of a fixed form; identifiers that are not plain lower-case names are left
# out in SQL, so no row can smuggle a separator or a line break.
SQL = r"""\set ON_ERROR_STOP 1
BEGIN TRANSACTION READ ONLY;
SET LOCAL statement_timeout = '15s';
SELECT 'ctx|' || current_setting('server_version_num') || '|' || current_setting('transaction_read_only');
SELECT to_regclass('_sqlx_migrations') IS NOT NULL AS has_table \gset
SELECT 'has|' || :'has_table';
\if :has_table
SELECT 'mig|' || version::text || '|' || success::text || '|' || encode(checksum, 'hex') || '|'
       || to_char(installed_on AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI"Z"')
  FROM _sqlx_migrations ORDER BY version DESC LIMIT 500;
\endif
SELECT 'col|' || table_name || '|' || column_name
  FROM information_schema.columns
 WHERE table_schema = current_schema() AND table_name IN (TABLES) AND column_name ~ '^[a-z0-9_]+$';
SELECT 'end|';
ROLLBACK;
"""
ROWS = {
    'ctx': re.compile(r'ctx\|([0-9]{5,6})\|(on|off)'),
    'has': re.compile(r'has\|(t|f)'),
    'mig': re.compile(r'mig\|([0-9]{1,18})\|(true|false)\|([0-9a-f]{0,128})\|'
                      r'([0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}Z)'),
    'col': re.compile(r'col\|([a-z0-9_]{1,63})\|([a-z0-9_]{1,63})'),
    'end': re.compile(r'end\|()'),
}
PSQL_FAILURES = (
    (r'password authentication failed', 'the server rejected the user or password'),
    (r'could not translate host name', 'the host name did not resolve'),
    (r'timeout expired|timed out', 'the connection timed out'),
    (r'Connection refused', 'the server refused the connection'),
    (r'SSL|certificate', 'TLS could not be established'),
    (r'database .* does not exist', 'the named database does not exist'),
    (r'endpoint', 'the database endpoint is disabled or was not found'),
    (r'statement timeout', 'the read hit its 15 second statement timeout'),
    (r'permission denied', 'the role may not read the schema'),
)


def expected_migrations():
    """Return {version: (file name, SHA-384 hex)}: what sqlx records per applied file."""
    expected = {}
    for path in sorted(MIGRATIONS.glob('*.sql')):
        expected[int(path.name.split('_', 1)[0])] = (path.name, hashlib.sha384(path.read_bytes()).hexdigest())
    return expected


def expected_objects():
    """Return {version: {(table, column or None)}} named by each migration file."""
    objects = {}
    for path in sorted(MIGRATIONS.glob('*.sql')):
        found = set()
        sql = re.sub(r'--[^\n]*', '', path.read_text())
        for statement in sql.split(';'):
            created = re.search(r'CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?(\w+)', statement, re.IGNORECASE)
            if created:
                found.add((created.group(1).lower(), None))
            altered = re.search(r'ALTER\s+TABLE\s+(?:IF\s+EXISTS\s+)?(?:ONLY\s+)?(\w+)', statement, re.IGNORECASE)
            if altered:
                for column in re.findall(r'ADD\s+COLUMN\s+(?:IF\s+NOT\s+EXISTS\s+)?(\w+)', statement, re.IGNORECASE):
                    found.add((altered.group(1).lower(), column.lower()))
        objects[int(path.name.split('_', 1)[0])] = found
    return objects


def ranges(versions):
    """Format [1,2,3,5] as '1-3, 5'."""
    spans, versions = [], sorted(versions)
    for version in versions:
        if spans and version == spans[-1][1] + 1:
            spans[-1][1] = version
        else:
            spans.append([version, version])
    return ', '.join(str(a) if a == b else f'{a}-{b}' for a, b in spans) or 'none'


def query_database(database_url, tables):
    """Run SQL through psql. Returns parsed rows by tag, or a fixed failure label.

    `tables` are the table names the migration files create: names from this
    checkout, checked again here before they are put into the statement.
    """
    names = sorted(table for table in tables if re.fullmatch(r'[a-z0-9_]{1,63}', table))
    sql = SQL.replace('TABLES', ', '.join(f"'{name}'" for name in names) or "''")
    env = dict(pg_environment(database_url), PATH=os.environ.get('PATH', '/usr/bin:/bin'), LC_ALL='C')
    try:
        done = subprocess.run(['psql', '-X', '-A', '-t', '-q', '-w', '-f', '-'], input=sql, env=env,
                              capture_output=True, text=True, timeout=90, check=False)
    except subprocess.TimeoutExpired:
        return None, '`psql` did not finish in 90 seconds'
    except (OSError, subprocess.SubprocessError):
        return None, '`psql` could not be started'
    rows, strange = collections.defaultdict(list), 0
    for line in filter(None, done.stdout.split('\n')):
        match = ROWS[line[:3]].fullmatch(line) if line[:3] in ROWS else None
        if match:
            rows[line[:3]].append(match.groups())
        else:
            strange += 1
    if done.returncode != 0:
        cause = next((label for pattern, label in PSQL_FAILURES if re.search(pattern, done.stderr, re.IGNORECASE)),
                     'a cause this script does not recognise')
        code = done.returncode if 0 <= done.returncode <= 255 else 'other'
        return None, f'the read-only query failed: {cause} (psql exit {code}; its messages are not printed)'
    # Certify nothing from a partial or odd answer: every part must be there, in the form expected.
    if strange or [len(rows[tag]) for tag in ('ctx', 'has', 'end')] != [1, 1, 1] or rows['ctx'][0][1] != 'on':
        return None, f'the read-only query returned an answer this script does not accept ({strange} odd rows)'
    if len(rows['mig']) >= 500:
        return None, 'the migration table holds 500 rows or more, which this script does not expect'
    return rows, None


def report_migrations(vercel_url, inspect_url=''):
    out()
    out('## Database migrations')
    expected = expected_migrations()
    out(f'- Expected from `crates/z-billing-store/migrations`: versions {ranges(expected)} ({len(expected)} files).')
    if inspect_url:
        if pg_environment(inspect_url) is None:
            out('- **Not read:** `INSPECT_DATABASE_URL` is set but is not a PostgreSQL URL with a host and a user '
                '(value not shown).')
            _unread.append('database (`INSPECT_DATABASE_URL` is not a usable PostgreSQL URL)')
            return
        out('- Read through the GitHub secret `INSPECT_DATABASE_URL`.')
        if vercel_url and database_identity(vercel_url) != database_identity(inspect_url):
            out('- `INSPECT_DATABASE_URL` names a different host, port or database from Production\'s `DATABASE_URL`.')
            _notes.append('`INSPECT_DATABASE_URL` does not name the database Production\'s `DATABASE_URL` names')
        database_url = inspect_url
    elif vercel_url:
        out('- Read through the Production `DATABASE_URL` returned by the Vercel API.')
        database_url = vercel_url
    elif DATABASE_SKIPPED in _warnings:
        out('- **Not checked:** Production\'s `DATABASE_URL` is a sensitive variable and `INSPECT_DATABASE_URL` '
            'is not set.')
        return
    else:
        out('- **Not read:** no usable production database URL (see above).')
        return
    objects_by_version = expected_objects()
    rows, failure = query_database(database_url, {o[0] for objects in objects_by_version.values() for o in objects})
    if rows is None:
        out(f'- **Not read:** {failure}.')
        _unread.append('database (the read-only query did not complete)')
        return
    out(f'- Connected read-only (`transaction_read_only` on) to PostgreSQL {int(rows["ctx"][0][0]) // 10000}; '
        'one transaction, rolled back.')
    applied = {int(v): (ok == 'true', checksum, installed) for v, ok, checksum, installed in rows['mig']}
    columns = set(rows['col'])
    tables = {table for table, _ in columns}
    if rows['has'][0][0] != 't':
        out('- **The database has no `_sqlx_migrations` table:** sqlx has never migrated it.')
    else:
        good = [v for v, row_ in applied.items() if row_[0]]
        out(f'- Applied successfully: versions {ranges(good)} ({len(good)}).')
        failed_rows = sorted(v for v, row_ in applied.items() if not row_[0])
        if failed_rows:
            out(f'- **Recorded as failed:** versions {ranges(failed_rows)}.')
        changed = sorted(v for v in good if v in expected and applied[v][1] != expected[v][1])
        if changed:
            out(f'- Applied from a file that has since changed (checksum differs): versions {ranges(changed)}.')
            _notes.append(f'migrations {ranges(changed)} were applied from files that have since changed')
        extra = sorted(v for v in applied if v not in expected)
        if extra:
            out(f'- Applied but with no file in this checkout: versions {ranges(extra)}.')
            _notes.append(f'the database records migrations {ranges(extra)}, which have no file in this checkout')
        if good:
            out(f'- Newest applied: version {max(good)}, installed {applied[max(good)][2]}.')
    missing = sorted(v for v in expected if v not in applied or not applied[v][0])
    # Names printed below come from the migration files in this checkout, never from the database.
    absent = {version: sorted((o for o in objects if (o[0] not in tables if o[1] is None else o not in columns)),
                              key=lambda o: (o[0], o[1] or ''))
              for version, objects in objects_by_version.items()}
    total = sum(len(objects) for objects in objects_by_version.values())
    gone = sum(len(objects) for objects in absent.values())
    out(f'- Tables and columns the migration files create: {total - gone} of {total} exist in the schema.')
    for version, objects in sorted(absent.items()):
        if objects:
            named = ', '.join(f'`{table}`' if column is None else f'`{table}.{column}`' for table, column in objects)
            out(f'  - Missing from version {version} (`{expected[version][0]}`): {named}')
    if gone and not missing:
        _blocking.append('the production schema lacks tables or columns although their migrations are recorded')
    if not applied and gone == 0:
        out('- **No migration is recorded, although every table and column the files create exists.** '
            'The schema was not applied by sqlx; indexes and constraints were not compared.')
        _blocking.append('the production database has no sqlx migration record to confirm its schema')
    elif missing:
        names = ', '.join(f'`{expected[v][0]}`' for v in missing)
        out(f'- **Missing migrations: versions {ranges(missing)}** ({names}).')
        _blocking.append(f'the production database is missing migrations {ranges(missing)}')
    else:
        out(f'- **All {len(expected)} expected migrations are applied.**')


def last_line(trace):
    while trace is not None and trace.tb_next is not None:
        trace = trace.tb_next
    return trace.tb_lineno if trace is not None else 0


def crashed(kind, error, trace):
    """Report a bug in this script by type and line only: messages can quote data."""
    print(f'internal error: {kind.__name__} at line {last_line(trace)}', file=sys.stderr)


def section(name, function, *args):
    """Run one report section; an unexpected response shape must not hide the others."""
    try:
        return function(*args)
    except Exception as error:  # pylint: disable=broad-except
        out(f'- **This section stopped early:** internal error {type(error).__name__} '
            f'at line {last_line(error.__traceback__)} of the script.')
        _unread.append(f'{name} (the script hit a response it did not expect)')
        return None


def confirm_release(api, project, production_url, deployment_url, sha, wait):
    """After a deploy: is the new deployment READY, this commit, and serving the production host?

    Read-only, like the rest of this script. Used by `deploy-production` in
    .github/workflows/ci.yml. Returns the exit status.
    """
    out('## Release check')
    host = urlsplit(production_url).hostname or ''
    deployment_host = urlsplit(deployment_url).hostname or ''
    protect(deployment_host)
    deadline = time.monotonic() + wait
    while True:
        detail = api.get('/v13/deployments/{deployment}', deployment=deployment_host)
        alias = api.get('/v4/aliases/{host}', host=host)
        identifier = detail.data.get('id')
        state = word(detail.data.get('readyState'), STATES, unset='unknown')
        serving = alias.data.get('deploymentId') or as_dict(alias.data.get('deployment')).get('id')
        problems = []
        if not detail.ok or not isinstance(identifier, str) or detail.data.get('projectId') not in (None, project['id']):
            problems.append(f'the new deployment could not be read ({failed(detail)})')
        else:
            if state != 'READY':
                problems.append(f'the new deployment is {state}, not READY')
            if detail.data.get('target') != 'production':
                problems.append('the new deployment does not target Production')
            if commit_of(detail.data)[0] != sha:
                problems.append(f'the new deployment records commit `{commit(commit_of(detail.data)[0])}`, '
                                f'not this run\'s `{commit(sha)}`')
            if not alias.ok:
                problems.append(f'the production host\'s alias could not be read ({failed(alias)})')
            elif serving != identifier:
                problems.append(f'the production host still points at deployment {short(serving)}, not the new '
                                f'{short(identifier)}. Vercel did not assign the production domain: after an '
                                'Instant Rollback it stops doing so until a deployment is promoted (see '
                                'docs/vercel-rust-preview.md, "Getting back to the last good deployment")')
        if not problems:
            out(f'- The production host is aliased to the new deployment {short(identifier)}: READY, '
                f'target production, commit `{commit(sha)}`.')
            return 0
        if state in ('ERROR', 'CANCELED') or time.monotonic() >= deadline:
            for problem in problems:
                out(f'- **Not confirmed:** {problem}.')
            return 1
        time.sleep(min(10, max(1, wait / 6)))


def main():
    sys.excepthook = crashed
    threading.excepthook = lambda args: crashed(args.exc_type, args.exc_value, args.exc_traceback)
    confirming = len(sys.argv) == 3 and sys.argv[1] == '--confirm-release'
    if len(sys.argv) > 1 and not confirming:
        sys.exit('usage: inspect-vercel-production.py [--confirm-release https://<deployment>.vercel.app]')
    if not confirming:
        out('# Vercel production inspection (read-only)')
        out()
        out(f'Run at {datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d %H:%MZ")}. '
            'GET requests to the Vercel API and one read-only database transaction; nothing was changed.')
        out()
    base = os.environ.get('VERCEL_API_BASE') or 'https://api.vercel.com'
    loopback = r'http://127\.0\.0\.1:\d{1,5}'
    if base != 'https://api.vercel.com' and not re.fullmatch(loopback, base):
        sys.exit('VERCEL_API_BASE may only name a loopback test server')
    token, org_id, project_id, production_url = (
        setting(name) for name in ('VERCEL_TOKEN', 'VERCEL_ORG_ID', 'VERCEL_PROJECT_ID', 'VERCEL_PRODUCTION_URL'))
    production_url = production_url.rstrip('/')
    # Optional read-only database URL from a GitHub secret. Registered with `scrub`
    # (whole and in parts) before anything is printed; never validated out loud.
    inspect_url = os.environ.get('INSPECT_DATABASE_URL', '').strip()
    protect(inspect_url, minimum=6)
    if inspect_url:
        pg_environment(inspect_url)
    for value in (token, org_id, project_id):
        protect(value, minimum=6)
    if not (token and org_id and project_id):
        sys.exit(1)
    if not re.fullmatch(r'https://[A-Za-z0-9.-]+|' + loopback, production_url):
        out('- `VERCEL_PRODUCTION_URL` must be `https://<host>` with no path.')
        sys.exit(1)
    try:
        seconds = min(60, max(1, int(os.environ.get('INSPECT_LOG_SECONDS', '40'))))
    except ValueError:
        seconds = 40
    api = Api(base, token, org_id)
    project = check_credentials(api, org_id, project_id)
    if project is None:
        out()
        out('**Result: stopped.** A credential above does not work, so nothing else could be read.')
        sys.exit(1)
    if confirming:
        sha = os.environ.get('GITHUB_SHA', '')
        if not re.fullmatch(r'https://[A-Za-z0-9-]+\.vercel\.app', sys.argv[2]) or not re.fullmatch(r'[0-9a-f]{40}', sha):
            out('- `--confirm-release` needs a `https://<deployment>.vercel.app` URL and `GITHUB_SHA`.')
            sys.exit(1)
        sys.exit(confirm_release(api, project, production_url, sys.argv[2], sha, seconds * 4))
    # Variables come first so the database URL's parts are registered with `scrub`
    # before anything else from outside is reported.
    database_url = section('environment variables', report_variables, api, project['id'], bool(inspect_url))
    section('project settings', report_settings, project)
    deployments = section('deployments', report_deployments, api, project['id']) or []
    serving = section('production domain', report_domain, api, project, production_url, deployments)
    section('health and runtime log', report_health_and_logs, api, project['id'], serving, production_url, seconds)
    section('database migrations', report_migrations, database_url, inspect_url)
    out()
    out('## Result')
    for item in _unread:
        out(f'- Could not read: {item}.')
    for item in _blocking:
        out(f'- Blocks a release: {item}.')
    for item in _warnings:
        out(f'- Warning: {item}.')
        if os.environ.get('GITHUB_ACTIONS') == 'true':
            # A run annotation with fixed text only; stderr keeps it out of the summary.
            print(f'::warning title=Vercel production inspection::{item}', file=sys.stderr, flush=True)
    for item in _notes:
        out(f'- Worth a look: {item}.')
    if not _unread and not _blocking:
        if _warnings:
            out('- Every check that could run passed; the warnings above name what was not checked.')
        else:
            out('- Every section was read and all expected migrations are applied.')
    sys.exit(1 if _unread or _blocking else 0)


if __name__ == '__main__':
    main()
