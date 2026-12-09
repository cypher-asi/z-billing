#!/usr/bin/env python3
"""Read-only check: is production serving the newest green commit on main?

Usage:
  scripts/check-deploy-drift.py [--production-url https://zpay.zero.tech]
      [--grace-minutes 20] [--pending-minutes 90]

It finds the newest commit on `main` whose CI passed, reads the commit
production reports in `GET /health` (`commit`), and fails when production has
been behind that commit for longer than a release takes.

"Green" means every test job of a `ci.yml` run for that main commit (push or
manual run) succeeded: `Build and test`, `PostgreSQL tests` and any other job
except the release jobs (`Release gate`, `Deploy to Vercel production`). A run
whose tests passed but whose deploy failed still makes its commit green: that
commit should be in production and is not, which is drift.

Timing: production should serve the newest green commit once that commit's
run has finished (its deploy job is part of the run). The check allows
--grace-minutes after the run's last job finished for alias propagation and
late runs. While a ci.yml run for a newer main commit is still going, that run
may release, so the check also allows --pending-minutes more before failing.

Exit status: 0 production is current (or within the allowance), 1 drift or a
check that could not be completed, 2 usage error.

Read-only: it sends only GET requests, to the GitHub API (with GITHUB_TOKEN
or GH_TOKEN when set, needs `actions: read`) and to `/health` on the
production host (no credentials). It deploys nothing and changes no setting.
Results go to stdout and, under GitHub Actions, to the job summary.
"""
import argparse
from datetime import datetime, timedelta, timezone
import json
import os
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

SHA_RE = re.compile(r'^[0-9a-f]{40}$')
RELEASE_JOBS = {'Release gate', 'Deploy to Vercel production'}
REQUIRED_JOB = 'Build and test'
MAIN_EVENTS = {'push', 'workflow_dispatch'}
MAX_RUN_PAGES = 3
USER_AGENT = 'zpay-deploy-drift-readonly'

_summary = []


def out(line=''):
    print(line)
    _summary.append(line)


def annotate(level, message):
    """GitHub Actions annotation (shows on the run page); plain text elsewhere."""
    if os.environ.get('GITHUB_ACTIONS') == 'true':
        print(f'::{level} title=Production deploy drift::{message}')
    else:
        print(f'{level}: {message}', file=sys.stderr)


def write_summary():
    path = os.environ.get('GITHUB_STEP_SUMMARY')
    if path:
        with open(path, 'a', encoding='utf-8') as handle:
            handle.write('\n'.join(_summary) + '\n')


class CheckError(Exception):
    """The check could not be completed; reported as a failure."""


def parse_time(value):
    if not value:
        return None
    return datetime.fromisoformat(value.replace('Z', '+00:00'))


def http_get(url, headers, timeout=20):
    request = urllib.request.Request(url, headers={'User-Agent': USER_AGENT, **headers}, method='GET')
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()
    except (urllib.error.URLError, OSError) as error:
        reason = getattr(error, 'reason', error)
        raise CheckError(f'GET {url} failed: {reason}') from None


class GitHub:
    def __init__(self, api_url, repo, token):
        self.base = api_url.rstrip('/') + f'/repos/{repo}'
        self.headers = {'Accept': 'application/vnd.github+json', 'X-GitHub-Api-Version': '2022-11-28'}
        if token:
            self.headers['Authorization'] = f'Bearer {token}'

    def get(self, path, allow=(200,), **query):
        url = self.base + path + ('?' + urllib.parse.urlencode(query) if query else '')
        for attempt in range(3):
            status, body = http_get(url, self.headers)
            if status < 500:
                break
            time.sleep(2 * (attempt + 1))
        if status not in allow:
            raise CheckError(f'GitHub API GET {path} answered {status}')
        try:
            return status, json.loads(body) if body else None
        except ValueError:
            raise CheckError(f'GitHub API GET {path} did not return JSON') from None

    def main_runs(self, workflow, branch):
        """ci.yml runs for main commits, newest first."""
        for page in range(1, MAX_RUN_PAGES + 1):
            _, data = self.get(f'/actions/workflows/{workflow}/runs', branch=branch,
                               per_page=100, page=page, exclude_pull_requests='true')
            runs = data.get('workflow_runs') or []
            for run in runs:
                if run.get('event') in MAIN_EVENTS and run.get('head_branch') == branch:
                    yield run
            if len(runs) < 100:
                return

    def jobs(self, run_id):
        _, data = self.get(f'/actions/runs/{run_id}/jobs', filter='latest', per_page=100)
        return data.get('jobs') or []

    def compare(self, base, head):
        status, data = self.get(f'/compare/{base}...{head}', allow=(200, 404, 422), per_page=1)
        return data if status == 200 else None


def run_is_green(jobs):
    tests = [job for job in jobs if job.get('name') not in RELEASE_JOBS]
    return (any(job.get('name') == REQUIRED_JOB for job in tests)
            and all(job.get('status') == 'completed' and job.get('conclusion') == 'success' for job in tests))


def finished_at(run, jobs):
    times = [parse_time(job.get('completed_at')) for job in jobs]
    times = [t for t in times if t]
    return max(times) if times else parse_time(run.get('updated_at'))


def newest_green(github, workflow, branch):
    """Returns (run, sha, finished, in_flight) for the newest green main commit.

    in_flight lists runs for newer main commits that have not finished yet.
    """
    in_flight = []
    examined = 0
    for run in github.main_runs(workflow, branch):
        examined += 1
        sha = run.get('head_sha') or ''
        if run.get('status') != 'completed':
            in_flight.append(run)
            continue
        jobs = github.jobs(run['id'])
        if run_is_green(jobs):
            return run, sha, finished_at(run, jobs), in_flight
    raise CheckError(f'no green {workflow} run for {branch} among the newest {examined} runs')


def production_commit(production_url):
    url = production_url.rstrip('/') + '/health'
    status, body = None, b''
    for attempt in range(3):
        try:
            status, body = http_get(url, {}, timeout=15)
        except CheckError:
            if attempt == 2:
                raise
            status = None
        if status == 200:
            break
        time.sleep(5 * (attempt + 1))
    if status != 200:
        raise CheckError(f'GET {url} answered {status}, not 200')
    try:
        data = json.loads(body)
        health, commit = data.get('status'), data.get('commit')
    except (ValueError, AttributeError):
        raise CheckError(f'GET {url} did not return a JSON object') from None
    if health != 'ok':
        raise CheckError(f'GET {url} reported status {str(health)[:40]!r}, not "ok"')
    if not isinstance(commit, str) or not SHA_RE.match(commit):
        raise CheckError(f'GET {url} does not report the commit it serves (`commit` is missing or not a full SHA)')
    return commit


def short(sha):
    return sha[:12]


def minutes(delta):
    return int(delta.total_seconds() // 60)


def check(args, now):
    github = GitHub(args.api_url, args.repo, args.token)
    out('## Production deploy drift')
    out()
    run, green, done, in_flight = newest_green(github, args.workflow, args.branch)
    lag = now - done if done else timedelta(0)
    out(f'- Newest green `{args.branch}` commit: `{short(green)}` '
        f'([run {run["id"]}]({run.get("html_url", "")}), finished {done:%Y-%m-%d %H:%MZ}, {minutes(lag)} min ago)')
    served = production_commit(args.production_url)
    out(f'- Production (`{args.production_url}`) serves: `{short(served)}`')
    for newer in in_flight:
        out(f'- Still running for a newer `{args.branch}` commit: `{short(newer.get("head_sha", ""))}` '
            f'([run {newer["id"]}]({newer.get("html_url", "")}), {newer.get("status")})')
    out()

    if served == green:
        out('**Result:** production serves the newest green commit.')
        return 0

    comparison = github.compare(green, served)
    relation = comparison.get('status') if comparison else None
    if relation == 'ahead':
        out(f'**Result:** production serves `{short(served)}`, which is {comparison.get("ahead_by")} commit(s) '
            f'ahead of the newest green commit. Not drift, but worth a look: it was deployed without a green run on record.')
        annotate('warning', f'production serves {short(served)}, newer than the newest green main commit {short(green)}')
        return 0
    if relation == 'behind':
        where = f'{comparison.get("behind_by")} commit(s) behind'
    elif relation == 'diverged':
        where = f'not on {args.branch}\'s history (diverged)'
    else:
        where = f'a commit GitHub does not know in {args.repo}'
    message = (f'production serves {short(served)}, {where} the newest green {args.branch} commit {short(green)}, '
               f'whose CI finished {minutes(lag)} min ago')

    grace = timedelta(minutes=args.grace_minutes)
    pending = timedelta(minutes=args.grace_minutes + args.pending_minutes)
    if lag <= grace:
        out(f'**Result:** within the deploy window ({args.grace_minutes} min): {message}.')
        annotate('notice', message)
        return 0
    if in_flight and lag <= pending:
        out(f'**Result:** behind, but a newer `{args.branch}` run is still going and may release '
            f'(allowed up to {args.grace_minutes + args.pending_minutes} min): {message}.')
        annotate('warning', message)
        return 0
    out(f'**Result: drift.** {message[0].upper() + message[1:]}; '
        f'a release takes under {args.grace_minutes} min. Check the newest {args.workflow} runs on {args.branch}: '
        f'a skipped or failed `Deploy to Vercel production` job, or a red tip of {args.branch}, leaves production behind. '
        f'See docs/vercel-rust-preview.md ("Deploy drift check").')
    annotate('error', message)
    return 1


def production_url(value):
    parsed = urllib.parse.urlsplit(value)
    loopback = parsed.scheme == 'http' and parsed.hostname in ('127.0.0.1', 'localhost')
    if not (parsed.scheme == 'https' or loopback) or not parsed.hostname or parsed.path not in ('', '/') \
            or parsed.query or parsed.username:
        raise argparse.ArgumentTypeError('must be https://<host> with no path, query or credentials')
    return value.rstrip('/')


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--production-url', type=production_url,
                        default=os.environ.get('PRODUCTION_URL') or 'https://zpay.zero.tech')
    parser.add_argument('--repo', default=os.environ.get('GITHUB_REPOSITORY') or 'cypher-asi/zpay')
    parser.add_argument('--branch', default='main')
    parser.add_argument('--workflow', default='ci.yml')
    parser.add_argument('--grace-minutes', type=int, default=20)
    parser.add_argument('--pending-minutes', type=int, default=90)
    parser.add_argument('--api-url', default=os.environ.get('GITHUB_API_URL') or 'https://api.github.com')
    parser.add_argument('--now', type=parse_time, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.grace_minutes < 0 or args.pending_minutes < 0:
        parser.error('--grace-minutes and --pending-minutes must not be negative')
    args.token = os.environ.get('GITHUB_TOKEN') or os.environ.get('GH_TOKEN') or ''
    now = args.now or datetime.now(timezone.utc)
    try:
        status = check(args, now)
    except CheckError as error:
        out()
        out(f'**Result: check failed.** {error}')
        annotate('error', str(error))
        status = 1
    write_summary()
    return status


if __name__ == '__main__':
    sys.exit(main())
