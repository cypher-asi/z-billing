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
- No response body, log line, error message or URL is ever printed. Output is
  built from an allowlist of fields; free text from outside is printed only
  when it is made of harmless characters (`safe`). Deployment URLs are left
  out, since an old deployment's URL would let anyone call old code.
- The database URL lives only in this process's memory and in the environment
  of the `psql` child. Every printed line also passes through `scrub`, which
  removes the token, both IDs and the database URL and its parts.

Exit status: 0 when every section could be read and all expected migrations
are applied; 1 otherwise. The report goes to stdout and, under GitHub Actions,
to the job summary. Tested by scripts/test-inspect-vercel-production.py.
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
MAX_BODY = 32 * 1024 * 1024
ROOT_DIRECTORIES = (None, '', '.', './')
# Variables that could hold a database URL under another name.
DATABASE_NAMES = re.compile(r'^(DATABASE|POSTGRES|PG|NEON)[A-Z0-9_]*$')

_secrets = set()
_blocking = []   # findings that make a release unsafe
_unread = []     # sections that could not be read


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


def safe(value, limit=80):
    """Return outside text only if it is short and made of harmless characters."""
    if value is None or value == '':
        return 'not set'
    if isinstance(value, bool):
        return 'yes' if value else 'no'
    text = str(value)
    if len(text) <= limit and re.fullmatch(r'[A-Za-z0-9 _./@:+-]+', text):
        return text
    return f'(not shown: {len(text)} characters)'


def when(millis):
    if not isinstance(millis, (int, float)) or millis <= 0:
        return 'unknown'
    stamp = datetime.datetime.fromtimestamp(millis / 1000, datetime.timezone.utc)
    return stamp.strftime('%Y-%m-%d %H:%MZ')


def short(identifier):
    """Deployment IDs are shown shortened: enough to cross-reference."""
    return safe(identifier[:12]) if isinstance(identifier, str) and identifier else 'none'


def http_get(base, path, headers, timeout=30):
    """The only network helper: one GET, no redirects, no other method.

    Returns (status, lower-cased headers, body); status 0 with the exception
    class name as body when the request could not be made.
    """
    parts = urlsplit(base)
    make = http.client.HTTPSConnection if parts.scheme == 'https' else http.client.HTTPConnection
    conn = make(parts.hostname, parts.port, timeout=timeout)
    try:
        conn.request('GET', path, headers=headers)
        response = conn.getresponse()
        body = response.read(MAX_BODY)
        return response.status, {k.lower(): v for k, v in response.getheaders()}, body
    except (OSError, http.client.HTTPException) as error:
        return 0, {}, type(error).__name__.encode()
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
            return Result(False, 0, None, f'network error {safe(body.decode())}', label)
        try:
            data = json.loads(body)
        except ValueError:
            data = None
        code = ''
        if isinstance(data, dict) and isinstance(data.get('error'), dict):
            code = safe(data['error'].get('code'))
            if data['error'].get('invalidToken'):
                code += ', invalidToken'
        return Result(status == 200 and data is not None, status, data, code, label)


def failed(result):
    """Describe a failed call: endpoint template, status and Vercel's error code."""
    return f'{result.label} answered {result.status or "nothing"} ({result.code or "no error code"})'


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
    """Test each secret on its own so a failure names the one that is wrong."""
    out('## Credentials')
    user = api.get('/v2/user')
    user_id = None
    if user.ok:
        user_id = (user.data.get('user') or {}).get('id')
        protect(user_id)
        out('- `VERCEL_TOKEN`: accepted.')
    else:
        out(f'- `VERCEL_TOKEN`: **not accepted**: {failed(user)}.')
        if user.status in (0, 401) or 'invalidToken' in user.code:
            return None
    if org_id.startswith('team_'):
        team = api.get('/v2/teams/{team}', team=org_id)
        if team.ok:
            out('- `VERCEL_ORG_ID`: a team this token can read.')
        else:
            out(f'- `VERCEL_ORG_ID`: **not usable**: {failed(team)}. Either the ID is not '
                'this team\'s ID or the token is not scoped to the team.')
    elif user_id and org_id == user_id:
        out('- `VERCEL_ORG_ID`: the token owner\'s personal account (not a team).')
    else:
        out('- `VERCEL_ORG_ID`: **suspect**: it has no `team_` prefix and is not the '
            'token owner\'s account ID.')
    project = api.get('/v9/projects/{project}', {'rollbackInfo': 'true'}, project=project_id)
    if not project.ok:
        out(f'- `VERCEL_PROJECT_ID`: **not usable**: {failed(project)}. With a valid token '
            'and team, 404 means no such project in that team; 403 means the token may not read it.')
        return None
    protect(project.data.get('id'))
    protect(project.data.get('accountId'))
    note = '' if project_id.startswith('prj_') else \
        ' The value is not a `prj_` ID; the API resolved it as a project name.'
    owner = 'matches' if project.data.get('accountId') == org_id else '**does not match**'
    out(f'- `VERCEL_PROJECT_ID`: found, project name `{safe(project.data.get("name"))}`; '
        f'its owner {owner} `VERCEL_ORG_ID`.{note}')
    return project.data


def report_settings(project):
    out()
    out('## Project settings')
    root = project.get('rootDirectory')
    at_root = root in ROOT_DIRECTORIES
    link = project.get('link') if isinstance(project.get('link'), dict) else None
    options = project.get('gitProviderOptions') or {}
    out(f'- Root Directory: {"repository root" if at_root else "`" + safe(root) + "`"}')
    out(f'- Framework preset: {safe(project.get("framework"))}; Node.js {safe(project.get("nodeVersion"))}')
    for label, key in (('Build', 'buildCommand'), ('Install', 'installCommand'),
                       ('Output directory', 'outputDirectory')):
        out(f'- {label} override: {safe(project.get(key))}')
    out(f'- Ignored Build Step command: {safe(project.get("commandForIgnoringBuildStep"))}')
    if link:
        repo = f'{safe(link.get("org"))}/{safe(link.get("repo"))}'
        hooks = link.get('deployHooks') or []
        out(f'- Git connection: {safe(link.get("type"))} `{repo}`, production branch '
            f'`{safe(link.get("productionBranch"))}`, connected {when(link.get("createdAt"))}')
        out(f'- Deploy hooks: {len(hooks)} (URLs not shown)')
    else:
        out('- Git connection: none')
    out(f'- Git provider option `createDeployments`: {safe(options.get("createDeployments"))}')
    out(f'- Production domains assigned automatically: {safe(project.get("autoAssignCustomDomains"))}')
    protection = project.get('ssoProtection')
    out('- Vercel Authentication: '
        + (safe(protection.get('deploymentType')) if isinstance(protection, dict) else 'off')
        + '; password protection: ' + ('on' if project.get('passwordProtection') else 'off'))
    out(f'- Project paused: {safe(bool(project.get("paused")))}')
    request = project.get('lastAliasRequest')
    if isinstance(request, dict):
        out(f'- Last promote or rollback: {safe(request.get("type"))}, {safe(request.get("jobStatus"))}, '
            f'{when(request.get("requestedAt"))}, to {short(request.get("toDeploymentId"))}')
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
        inner = (ROOT / str(root) / 'vercel.json').is_file() if safe(root) == str(root) else False
        out('**`git.deploymentEnabled`:** the project is connected to Git and its Root Directory '
            'is a subdirectory, so the root `vercel.json` is **not** read. '
            + ('That directory has its own `vercel.json` in this checkout.' if inner else
               'That directory has no `vercel.json` in this checkout, so only the dashboard '
               'settings above keep Git pushes from deploying.'))
        _blocking.append('Root Directory is not the repository root: `vercel deploy --prebuilt` '
                         'would look for `.vercel/output` in the subdirectory')
    return at_root, link


def commit_of(deployment):
    meta = deployment.get('meta') if isinstance(deployment.get('meta'), dict) else {}
    source = deployment.get('gitSource') if isinstance(deployment.get('gitSource'), dict) else {}
    return meta.get('githubCommitSha') or source.get('sha') or '', meta.get('githubCommitRef') or source.get('ref')


def state_of(deployment):
    state = safe(deployment.get('readyState') or deployment.get('state'))
    substate = deployment.get('readySubstate')
    return f'{state} ({safe(substate)})' if substate else state


def row(deployment):
    sha, ref = commit_of(deployment)
    created = deployment.get('created') or deployment.get('createdAt')
    return (f'| {when(created)} | {short(deployment.get("uid") or deployment.get("id"))} '
            f'| {safe(deployment.get("target") or "preview")} | {state_of(deployment)} '
            f'| {safe(deployment.get("source"))} | {safe(sha[:7])} | {safe(ref, 60)} |')


def report_deployments(api, project_id):
    out()
    out('## Deployments')
    listing = api.get('/v7/deployments', {'projectId': project_id, 'limit': '100'})
    if not listing.ok:
        out(f'- Could not list deployments: {failed(listing)}.')
        _unread.append('deployments')
        return []
    deployments = [d for d in listing.data.get('deployments') or [] if isinstance(d, dict)]
    production = [d for d in deployments if d.get('target') == 'production']
    states = collections.Counter(safe(d.get('readyState') or d.get('state')) for d in production)
    counted = ', '.join(f'{state} {count}' for state, count in sorted(states.items())) or 'none'
    out(f'- Newest {len(deployments)} deployments read; {len(production)} target Production ({counted}); '
        f'{len(deployments) - len(production)} are Preview.')
    ready = [d for d in production if (d.get('readyState') or d.get('state')) == 'READY']
    if ready:
        sha, _ = commit_of(ready[0])
        out(f'- **A Production deployment that built successfully exists.** Newest: '
            f'{short(ready[0].get("uid"))}, commit `{safe(sha[:7])}`, {when(ready[0].get("created"))}; '
            f'{len(ready)} in total.')
    else:
        out('- No Production deployment in state READY.')
    by_git = [d for d in deployments if d.get('source') == 'git']
    if by_git:
        sha, ref = commit_of(by_git[0])
        out(f'- Newest deployment created by Vercel\'s Git integration: {when(by_git[0].get("created"))}, '
            f'{safe(by_git[0].get("target") or "preview")}, branch `{safe(ref, 60)}`, commit `{safe(sha[:7])}`.')
    else:
        out('- No deployment in this list was created by Vercel\'s Git integration.')
    header = ['', '| Created (UTC) | ID | Target | State | Source | Commit | Branch |',
              '|---|---|---|---|---|---|---|']
    for title, rows in (('Production, newest 20', production[:20]),
                        ('Preview, newest 10', [d for d in deployments if d.get('target') != 'production'][:10])):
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
        log = subprocess.run(['git', '-C', str(ROOT), 'log', '--first-parent', '-n', '20', '--format=%H %cI'],
                             capture_output=True, text=True, timeout=20, check=True).stdout.split('\n')
    except (OSError, subprocess.SubprocessError):
        return
    by_sha = collections.defaultdict(list)
    for deployment in deployments:
        by_sha[commit_of(deployment)[0]].append(deployment)
    out()
    out('**This checkout\'s newest commits and their deployments**')
    out()
    out('| Commit | Committed | Deployments |')
    out('|---|---|---|')
    for line in filter(None, log):
        sha, _, date = line.partition(' ')
        found = '; '.join(f'{safe(d.get("target") or "preview")} {state_of(d)} via {safe(d.get("source"))}'
                          for d in by_sha.get(sha, [])) or 'none'
        out(f'| `{safe(sha[:7])}` | {safe(date)} | {found} |')


def report_domain(api, project, production_url, deployments):
    """Find the deployment that serves the production host. Returns its ID."""
    out()
    out('## What serves the production domain')
    host = urlsplit(production_url).hostname or ''
    domains = api.get('/v9/projects/{project}/domains', {'limit': '100'}, project=project['id'])
    if domains.ok:
        names = [d for d in domains.data.get('domains') or [] if isinstance(d, dict)]
        listed = ', '.join(f'`{safe(d.get("name"))}`' + ('' if d.get('verified') else ' (unverified)')
                           + (f' (redirects to {safe(d.get("redirect"))})' if d.get('redirect') else '')
                           for d in names) or 'none'
        out(f'- Project domains: {listed}')
        mine = [d for d in names if d.get('name') == host]
        out(f'- `{safe(host)}` is ' + ('a domain of this project.' if mine else '**not** a domain of this project.'))
    else:
        out(f'- Could not list project domains: {failed(domains)}.')
    target = ((project.get('targets') or {}).get('production') or {}) if isinstance(project.get('targets'), dict) else {}
    if target:
        sha, _ = commit_of(target)
        out(f'- Project\'s current production deployment: {short(target.get("id"))}, '
            f'{state_of(target)}, commit `{safe(sha[:7])}`, {when(target.get("createdAt"))}')
    else:
        out('- Project has no current production deployment.')
    alias = api.get('/v4/aliases/{host}', host=host)
    serving = None
    if alias.ok:
        serving = alias.data.get('deploymentId')
        same = alias.data.get('projectId') == project['id']
        out(f'- `{safe(host)}` is aliased to deployment {short(serving)}, which belongs to '
            + ('this project.' if same else '**another project**.'))
    else:
        out(f'- No alias record for `{safe(host)}` readable with this token: {failed(alias)}.')
        serving = target.get('id')
    if not serving:
        return None
    detail = api.get('/v13/deployments/{deployment}', deployment=serving)
    if not detail.ok:
        out(f'- Could not read that deployment: {failed(detail)}.')
        return serving
    data = detail.data
    sha, ref = commit_of(data)
    settings = data.get('projectSettings') if isinstance(data.get('projectSettings'), dict) else {}
    out(f'- Serving deployment: {state_of(data)}, target {safe(data.get("target") or "preview")}, '
        f'source {safe(data.get("source"))}, commit `{safe(sha[:7])}` on `{safe(ref, 60)}`, '
        f'created {when(data.get("createdAt"))}')
    if 'rootDirectory' in settings:
        root = settings.get('rootDirectory')
        out('- Root Directory when it was built: '
            + ('repository root' if root in ROOT_DIRECTORIES else f'`{safe(root)}`'))
    names = data.get('env')
    if isinstance(names, list):
        has = 'has' if 'DATABASE_URL' in names else '**does not have**'
        out(f'- It was created with {len(names)} environment variables and {has} `DATABASE_URL`.')
    newer = [d for d in deployments if d.get('target') == 'production'
             and (d.get('created') or 0) > (data.get('createdAt') or 0)]
    if newer:
        out(f'- {len(newer)} newer Production deployment(s) exist that do not serve the domain.')
    return serving


def get_health(production_url):
    base = production_url.rstrip('/')
    status, headers, body = http_get(base, '/health', {'User-Agent': 'zpay-inspect-readonly'}, timeout=20)
    error = headers.get('x-vercel-error')
    try:
        answer = json.loads(body).get('status') if status == 200 else None
    except (ValueError, AttributeError):
        answer = None
    return status, error, answer


# Signatures of known failures in a function log line. Lines are matched, never printed.
CAUSES = (
    (r'requires DATABASE_URL', '`DATABASE_URL` is not set for the function'),
    (r'cannot reach PostgreSQL', 'the function could not connect to PostgreSQL at startup'),
    (r'password authentication failed|28P01', 'PostgreSQL rejected the user or password'),
    (r'PoolTimedOut|pool timed out|timed out|TimedOut', 'a connection or request timed out'),
    (r'failed to lookup address|Name or service not known|dns error', 'the database host name did not resolve'),
    (r'ConnectionRefused|Connection refused', 'the database refused the connection'),
    (r'certificate|Tls\(|tls handshake|InvalidCertificate', 'TLS to the database failed'),
    (r'endpoint is disabled|endpoint.{0,40}not found|compute.{0,40}(suspend|quota)', 'the database endpoint is disabled or missing'),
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
    (r'Runtime exited|exit status|Runtime\.ExitError|signal: ', 'the function process exited'),
    (r'out of memory|OOM|memory limit', 'the function ran out of memory'),
    (r'address already in use|AddrInUse', 'the function could not bind its port'),
)
# Harmless structure worth showing: Rust error type names and the like.
STRUCTURE = (
    (r'\b([A-Z][A-Za-z0-9]{2,40})\s*[({]', 'type'),
    (r'\bkind: ([A-Z][A-Za-z]{2,40})\b', 'kind'),
    (r'\bcode: "?([0-9A-Z]{5})"?', 'SQLSTATE'),
    (r'\b(exit status \d{1,3})\b', 'exit'),
    (r'\b(signal: [a-z ]{3,30})', 'signal'),
    (r'panicked at ([A-Za-z0-9_./-]{1,120}:\d{1,6}:\d{1,4})', 'panic at'),
)


def classify(message):
    causes = [label for pattern, label in CAUSES if re.search(pattern, message, re.IGNORECASE)]
    tokens = [f'{name} {match}' for pattern, name in STRUCTURE for match in re.findall(pattern, message)]
    return causes, tokens


def tail_runtime_logs(api, project_id, deployment_id, seconds, poke):
    """Follow the deployment's runtime log while `poke` calls the function."""
    chunks, state = [], {'status': None, 'conn': None}

    def reader():
        parts = urlsplit(api.base)
        make = http.client.HTTPSConnection if parts.scheme == 'https' else http.client.HTTPConnection
        conn = state['conn'] = make(parts.hostname, parts.port, timeout=seconds + 10)
        try:
            # The Vercel CLI reads this stream the same way: JSON lines, new entries only.
            conn.request('GET', api.path('/v1/projects/{project}/deployments/{deployment}/runtime-logs',
                                         {'format': 'lines'}, project=project_id, deployment=deployment_id),
                         headers={**api.headers, 'Accept': 'application/stream+json'})
            response = conn.getresponse()
            state['status'] = response.status
            while response.status == 200:
                line = response.readline(1024 * 1024)
                if not line:
                    break
                chunks.append(line)
        except (OSError, http.client.HTTPException, ValueError, AttributeError):
            pass

    thread = threading.Thread(target=reader, daemon=True)
    started = time.monotonic()
    thread.start()
    time.sleep(seconds * 0.15)
    pokes = [poke()]
    time.sleep(seconds * 0.25)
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
    host, scheme = safe(urlsplit(production_url).hostname), safe(urlsplit(production_url).scheme)

    def poke():
        return get_health(production_url)

    if serving:
        status, entries, pokes = tail_runtime_logs(api, project_id, serving, seconds, poke)
    else:
        status, entries, pokes = None, [], [poke()]
    for code, error, answer in pokes:
        detail = f', `x-vercel-error: {safe(error)}`' if error else (f', status `{safe(answer)}`' if answer else '')
        out(f'- `GET {scheme}://{host}/health` answered {code or "nothing"}{detail}')
    if not serving:
        out('- Runtime log not read: no deployment was identified for the domain.')
        return
    if status != 200:
        out(f'- Runtime log not readable with this token: the log stream answered {status or "nothing"}.')
        return
    levels = collections.Counter(safe(e.get('level')) for e in entries)
    codes = collections.Counter(str(e.get('responseStatusCode')) for e in entries
                                if isinstance(e.get('responseStatusCode'), int) and e.get('responseStatusCode') > 0)
    out(f'- Runtime log of the serving deployment: {len(entries)} lines in {seconds} seconds'
        + (' (' + ', '.join(f'{level} {count}' for level, count in sorted(levels.items())) + ')' if entries else '')
        + '. Lines are matched against known failures and never printed.')
    if codes:
        out('- Response status codes in the log: ' + ', '.join(f'{c} x{n}' for c, n in sorted(codes.items())))
    causes, tokens, unmatched = collections.Counter(), collections.Counter(), 0
    for entry in entries:
        found, structure = classify(str(entry.get('message') or ''))
        causes.update(found)
        tokens.update(structure)
        unmatched += not found
    for cause, count in causes.most_common():
        out(f'- Recognised cause: **{cause}** (x{count})')
    if tokens:
        out('- Error structure seen: ' + ', '.join(f'{safe(token, 140)} (x{count})'
                                                 for token, count in tokens.most_common(15)))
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


def targets_of(entry):
    target = entry.get('target')
    return [target] if isinstance(target, str) else [t for t in target or [] if isinstance(t, str)]


def read_value(api, project_id, entry):
    """Return the decrypted value of one variable, or None when Vercel withholds it."""
    if not isinstance(entry.get('id'), str):
        return None
    result = api.get('/v1/projects/{project}/env/{env}', project=project_id, env=entry['id'])
    value = result.data.get('value') if result.ok and isinstance(result.data, dict) else None
    if not isinstance(value, str) or not value:
        return None
    protect(value, minimum=6)
    return value if pg_environment(value) else None


def report_variables(api, project_id):
    """List the code's variables by name and return the Production DATABASE_URL, if readable."""
    out()
    out('## Environment variables')
    listing = api.get('/v10/projects/{project}/env', project=project_id)
    if not listing.ok:
        out(f'- Could not list environment variables: {failed(listing)}.')
        _unread.append('environment variables')
        return None
    entries = listing.data.get('envs') if isinstance(listing.data, dict) else listing.data
    entries = [e for e in entries or [] if isinstance(e, dict) and isinstance(e.get('key'), str)]
    known = code_variables()
    shown = sorted((e for e in entries if e['key'] in known or DATABASE_NAMES.match(e['key'])),
                   key=lambda e: e['key'])
    out(f'- {len(entries)} variables; {len(shown)} are read by the code or look like database settings '
        '(names, types and targets only; values are never printed):')
    for entry in shown:
        branch = f', branch `{safe(entry.get("gitBranch"), 60)}`' if entry.get('gitBranch') else ''
        out(f'  - `{safe(entry["key"])}`: {safe(entry.get("type"))}, '
            f'{safe("+".join(targets_of(entry)) or "no target")}{branch}')
    missing = sorted(name for name in ('DATABASE_URL', 'SERVICE_API_KEY')
                     if not any(e['key'] == name and 'production' in targets_of(e) for e in entries))
    if missing:
        out('- Not set for Production: ' + ', '.join(f'`{name}`' for name in missing))
    urls = [e for e in entries if e['key'] == 'DATABASE_URL']
    production = [e for e in urls if 'production' in targets_of(e)]
    preview = [e for e in urls if 'preview' in targets_of(e)]
    if not production:
        out('- **`DATABASE_URL` has no Production value**, so the function cannot start there.')
        _unread.append('database (no Production DATABASE_URL on the project)')
        return None
    value = read_value(api, project_id, production[0])
    if value is None:
        out(f'- `DATABASE_URL` for Production is stored as type `{safe(production[0].get("type"))}` and '
            'Vercel did not return a usable PostgreSQL URL for it. Secret (Sensitive) variables are '
            'write-only, so the database cannot be reached through this token.')
        _unread.append('database (Production DATABASE_URL is not readable through the Vercel API)')
    if not preview:
        out('- Preview deployments have no `DATABASE_URL`.')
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
                + ('**the same database as Production**.' if same else 'a different database from Production.'))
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
    for value in (url, password, host, host.split('.')[0], parts.netloc):
        protect(value, minimum=5)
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
    host = env.get('PGHOST', '')
    # Neon's pooled and direct endpoints are the same database.
    return host.replace('-pooler.', '.'), env.get('PGDATABASE')


SQL = r"""\set ON_ERROR_STOP 1
BEGIN TRANSACTION READ ONLY;
SET LOCAL statement_timeout = '15s';
SELECT 'ctx|' || current_setting('server_version_num') || '|' || current_setting('transaction_read_only');
SELECT to_regclass('_sqlx_migrations') IS NOT NULL AS has_table \gset
\if :has_table
SELECT 'mig|' || version::text || '|' || success::text || '|' || encode(checksum, 'hex') || '|'
       || to_char(installed_on AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI"Z"')
  FROM _sqlx_migrations ORDER BY version;
\endif
SELECT 'col|' || table_name || '|' || column_name
  FROM information_schema.columns WHERE table_schema = current_schema();
ROLLBACK;
"""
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


def report_migrations(database_url):
    out()
    out('## Database migrations')
    expected = expected_migrations()
    out(f'- Expected from `crates/z-billing-store/migrations`: versions {ranges(expected)} ({len(expected)} files).')
    if database_url is None:
        out('- **Not read:** no usable production database URL (see above).')
        return
    env = dict(pg_environment(database_url), PATH=os.environ.get('PATH', '/usr/bin:/bin'), LC_ALL='C')
    try:
        done = subprocess.run(['psql', '-X', '-A', '-t', '-q', '-w', '-f', '-'], input=SQL, env=env,
                              capture_output=True, text=True, timeout=90, check=False)
    except (OSError, subprocess.SubprocessError) as error:
        out(f'- **Not read:** `psql` could not run ({safe(type(error).__name__)}).')
        _unread.append('database (psql could not run)')
        return
    lines = [line.split('|') for line in done.stdout.splitlines()]
    context = next((line for line in lines if line[0] == 'ctx' and len(line) == 3), None)
    if done.returncode != 0 or context is None:
        cause = next((label for pattern, label in PSQL_FAILURES if re.search(pattern, done.stderr, re.IGNORECASE)),
                     'a cause this script does not recognise')
        out(f'- **Not read:** the read-only query failed: {cause} (psql exit {done.returncode}; '
            'its messages are not printed).')
        _unread.append('database (the read-only query failed)')
        return
    out(f'- Connected read-only (`transaction_read_only` {safe(context[2])}) to PostgreSQL '
        f'{safe(context[1][:-4])}; one transaction, rolled back.')
    applied = {int(line[1]): line for line in lines if line[0] == 'mig' and len(line) == 5 and line[1].isdigit()}
    columns = {(line[1], line[2]) for line in lines if line[0] == 'col' and len(line) == 3}
    tables = {table for table, _ in columns}
    if '_sqlx_migrations' not in tables and not applied:
        out('- **The database has no `_sqlx_migrations` table:** sqlx has never migrated it.')
    else:
        good = [v for v, line in applied.items() if line[2] == 'true']
        out(f'- Applied successfully: versions {ranges(good)} ({len(good)}).')
        failed_rows = sorted(v for v, line in applied.items() if line[2] != 'true')
        if failed_rows:
            out(f'- **Recorded as failed:** versions {ranges(failed_rows)}.')
        changed = sorted(v for v in good if v in expected and applied[v][3] != expected[v][1])
        if changed:
            out(f'- Applied from a file that has since changed (checksum differs): versions {ranges(changed)}.')
        extra = sorted(v for v in applied if v not in expected)
        if extra:
            out(f'- Applied but with no file in this checkout: versions {ranges(extra)}.')
        if applied:
            newest = applied[max(applied)]
            out(f'- Newest applied: version {safe(newest[1])}, installed {safe(newest[4])}.')
    missing = sorted(v for v in expected if v not in applied or applied[v][2] != 'true')
    objects_by_version = expected_objects()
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


def main():
    sys.excepthook = crashed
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
    for value in (token, org_id, project_id):
        protect(value, minimum=6)
    if not (token and org_id and project_id):
        sys.exit(1)
    if not re.fullmatch(r'https://[A-Za-z0-9.-]+|' + loopback, production_url):
        out('- `VERCEL_PRODUCTION_URL` must be `https://<host>` with no path.')
        sys.exit(1)
    try:
        seconds = min(60, max(1, int(os.environ.get('INSPECT_LOG_SECONDS', '25'))))
    except ValueError:
        seconds = 25
    api = Api(base, token, org_id)
    project = check_credentials(api, org_id, project_id)
    if project is None:
        out()
        out('**Result: stopped.** A credential above does not work, so nothing else could be read.')
        sys.exit(1)
    section('project settings', report_settings, project)
    deployments = section('deployments', report_deployments, api, project['id']) or []
    serving = section('production domain', report_domain, api, project, production_url, deployments)
    section('health and runtime log', report_health_and_logs, api, project['id'], serving, production_url, seconds)
    database_url = section('environment variables', report_variables, api, project['id'])
    section('database migrations', report_migrations, database_url)
    out()
    out('## Result')
    for item in _unread:
        out(f'- Could not read: {item}.')
    for item in _blocking:
        out(f'- Blocks a release: {item}.')
    if not _unread and not _blocking:
        out('- Every section was read and all expected migrations are applied.')
    sys.exit(1 if _unread or _blocking else 0)


if __name__ == '__main__':
    main()
