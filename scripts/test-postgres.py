#!/usr/bin/env python3
"""Run every ignored test that needs only a disposable PostgreSQL server.

Usage: DATABASE_URL=postgres://user:pass@host:port/postgres scripts/test-postgres.py
       scripts/test-postgres.py --list    (print the selection, run nothing)

DATABASE_URL must name a throwaway server: the tests create and drop
databases on it. Never point it at a real database.

Selection rule. A test target is run with `--ignored` only when every
`#[ignore]` in it gives a reason that mentions "PostgreSQL", such as
`#[ignore = "requires disposable PostgreSQL"]`. A target whose ignored tests
need anything else (live Stripe keys, a running API, a manual step) is left
out. A target that mixes the two is an error, so a PostgreSQL test is never
skipped silently: move the other test to its own file.

Targets are each package's library (`src/**/*.rs`) and each top-level
integration test file (`tests/*.rs`).
"""
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
IGNORE = re.compile(r'#\[ignore(?:\s*=\s*"([^"]*)")?\s*\]')
POSTGRES = 'PostgreSQL'


def ignore_reasons(files):
    """Return the reason of every #[ignore] in `files` ('' when bare)."""
    reasons = []
    for path in files:
        reasons += [m.group(1) or '' for m in IGNORE.finditer(path.read_text())]
    return reasons


def packages():
    """Yield (name, directory) for each workspace package with Rust sources."""
    for manifest in [ROOT / 'Cargo.toml', *sorted(ROOT.glob('crates/*/Cargo.toml'))]:
        package = tomllib.loads(manifest.read_text()).get('package')
        if package:
            yield package['name'], manifest.parent


def targets(directory):
    """Yield (cargo target flag, files) for the package's lib and tests."""
    src = directory / 'src'
    if (src / 'lib.rs').exists():
        yield ['--lib'], sorted(src.rglob('*.rs'))
    for test in sorted((directory / 'tests').glob('*.rs')):
        yield ['--test', test.stem], [test]


def select():
    """Return ({package: [target flags]}, [excluded descriptions])."""
    selected, excluded, mixed = {}, [], []
    for name, directory in packages():
        for flag, files in targets(directory):
            reasons = ignore_reasons(files)
            if not reasons:
                continue
            label = f'{name} {" ".join(flag)}'
            postgres = [r for r in reasons if POSTGRES in r]
            other = sorted({r or '(no reason)' for r in reasons if POSTGRES not in r})
            if postgres and other:
                mixed.append(f'{label}: PostgreSQL tests mixed with {other}')
            elif postgres:
                selected.setdefault(name, []).extend(flag)
                print(f'run      {label} ({len(postgres)} ignored PostgreSQL tests)')
            else:
                excluded.append(f'{label}: {other}')
    for line in excluded:
        print(f'exclude  {line}')
    if mixed:
        for line in mixed:
            print(f'error    {line}', file=sys.stderr)
        sys.exit('split mixed targets so PostgreSQL tests are not skipped')
    return selected


def main():
    selected = select()
    if '--list' in sys.argv[1:]:
        return
    if not os.environ.get('DATABASE_URL'):
        sys.exit('DATABASE_URL must name a disposable PostgreSQL server')
    for name, flags in selected.items():
        command = ['cargo', 'test', '--locked', '-p', name, *flags, '--', '--ignored']
        print('+', ' '.join(command), flush=True)
        subprocess.run(command, cwd=ROOT, check=True)


if __name__ == '__main__':
    main()
