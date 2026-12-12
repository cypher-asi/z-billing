#!/usr/bin/env python3
"""Run a command against a throwaway local PostgreSQL cluster.

Usage: scripts/with-throwaway-postgres.py COMMAND [ARG...]

Makes a new cluster in a temporary folder with the server binaries in
`/usr/bin/pg_config --bindir`, listening on 127.0.0.1 at a free port (and a
private Unix socket), trusting local connections as user `postgres`. Runs
COMMAND with DATABASE_URL naming it, then stops the server and deletes the
folder. Exits with COMMAND's status.

No secret is involved and nothing outside the temporary folder is touched.
Must run as a non-root user (initdb refuses root). scripts/ci-check.sh uses
it for the PostgreSQL tests when DATABASE_URL isn't set.
"""
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time


def free_port():
    with socket.socket() as probe:
        probe.bind(('127.0.0.1', 0))
        return probe.getsockname()[1]


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__.strip().splitlines()[2])
    if os.geteuid() == 0:
        sys.exit('with-throwaway-postgres: run as a non-root user (initdb refuses root)')
    bindir = Path(subprocess.run(['/usr/bin/pg_config', '--bindir'], check=True,
                                 capture_output=True, text=True).stdout.strip())
    with tempfile.TemporaryDirectory(prefix='zpay-pg-') as tmp:
        tmp = Path(tmp)
        data, sock = tmp / 'data', tmp / 'socket'
        sock.mkdir(mode=0o700)
        subprocess.run([bindir / 'initdb', '-D', data, '-U', 'postgres', '--auth=trust',
                        '--no-sync', '-E', 'UTF8'], check=True, stdout=subprocess.DEVNULL)
        port = free_port()
        log = (tmp / 'postgres.log').open('w')
        server = subprocess.Popen(
            [bindir / 'postgres', '-D', data, '-h', '127.0.0.1', '-p', str(port), '-k', sock,
             '-c', 'fsync=off', '-c', 'synchronous_commit=off', '-c', 'full_page_writes=off',
             '-c', 'max_connections=200'],
            stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            deadline = time.monotonic() + 30
            pidfile = data / 'postmaster.pid'
            while not (pidfile.exists() and pidfile.read_text().rstrip().endswith('\nready')):
                if server.poll() is not None:
                    sys.stderr.write((tmp / 'postgres.log').read_text())
                    sys.exit(f'with-throwaway-postgres: postgres exited during startup ({server.returncode})')
                if time.monotonic() > deadline:
                    sys.exit('with-throwaway-postgres: postgres did not become ready in 30s')
                time.sleep(0.05)
            url = f'postgres://postgres@127.0.0.1:{port}/postgres'
            print(f'with-throwaway-postgres: PostgreSQL ready on 127.0.0.1:{port}', flush=True)
            return subprocess.run(sys.argv[1:], env=dict(os.environ, DATABASE_URL=url)).returncode
        finally:
            if server.poll() is None:
                server.send_signal(signal.SIGINT)  # fast shutdown
            try:
                server.wait(timeout=20)
            except subprocess.TimeoutExpired:
                os.killpg(server.pid, signal.SIGKILL)
                server.wait(timeout=5)
            log.close()


if __name__ == '__main__':
    sys.exit(main())
