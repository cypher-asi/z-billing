#!/usr/bin/env python3
"""Reproduce operator-app/vendor/ from the pinned npm tarballs (React, React DOM, Inter).

Offline by default: the tarballs are read from a local cache directory and the
run stops if one is missing. Network access happens only with --download, which
fetches the registry metadata and the tarball over HTTPS, requires both to match
the pins below, and only then stores the tarball in the cache.

Every tarball (cached or downloaded) must match its pinned npm sha512 integrity
before anything is extracted. Only package/LICENSE and
package/umd/<name>.production.min.js are read from each React tarball, and
only package/LICENSE and the four latin woff2 files (400, 500, 600, 700) from
@fontsource/inter, the face zauth's sign-in page uses; nothing else is
extracted and no archive paths are written to disk. The script then rewrites
vendor/<name>/... and vendor/provenance.json deterministically.

Usage (from operator-app/):

    python3 vendor/build_vendor.py                # offline, from the cache
    python3 vendor/build_vendor.py --download     # fill the cache once, then build
    python3 vendor/build_vendor.py --cache-dir DIR
"""

import argparse
import base64
import hashlib
import io
import json
import os
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

VENDOR_DIR = Path(__file__).resolve().parent
REGISTRY = "https://registry.npmjs.org"

# Pinned packages. The integrity values are the registry's dist.integrity.
PACKAGES = [
    {
        "name": "react",
        "version": "18.3.1",
        "tarball": f"{REGISTRY}/react/-/react-18.3.1.tgz",
        "integrity": "sha512-wS+hAgJShR0KhEvPJArfuPVN1+Hz1t0Y6n5jLrGQbkb4urgPE/0Rve+1kMB1v/oWgHgm4WIcV+i7F2pTVj+2iQ==",
    },
    {
        "name": "react-dom",
        "version": "18.3.1",
        "tarball": f"{REGISTRY}/react-dom/-/react-dom-18.3.1.tgz",
        "integrity": "sha512-5m4nQKp+rZRb09LNH59GM4BxTh9251/ylbKIbpe7TpGxfJ+9kv6BLkLBXIjjspbgbnIBNqlI23tRnTWT0snUIw==",
    },
    {
        # The font zauth bundles (web/package-lock.json at zauth 3330f42).
        "name": "@fontsource/inter",
        "dir": "fontsource-inter",
        "license": "OFL-1.1",
        "version": "5.3.1",
        "tarball": f"{REGISTRY}/@fontsource/inter/-/inter-5.3.1.tgz",
        "integrity": "sha512-RaUCOltVCcHt10SO6RK5+93r+TfQkvgqZNetztdxEfEwb/+nLNGrDryDKg3giaDv5w5b9jL3WGFh4PIBUHhRHw==",
    },
]

INTER_WEIGHTS = (400, 500, 600, 700)

DOWNLOAD_TIMEOUT_SECONDS = 60
MAX_DOWNLOAD_BYTES = 32 * 1024 * 1024


class VendorError(Exception):
    pass


def default_cache_dir():
    base = os.environ.get("XDG_CACHE_HOME") or os.path.join(Path.home(), ".cache")
    return Path(base) / "zpay-operator-app" / "npm-tarballs"


def npm_integrity(data):
    return "sha512-" + base64.b64encode(hashlib.sha512(data).digest()).decode("ascii")


def vendor_dir_name(pkg):
    return pkg.get("dir", pkg["name"])


def extracted_files(pkg):
    """(path inside the tarball, path relative to vendor/) for each kept file."""
    name = pkg["name"]
    if name == "@fontsource/inter":
        folder = vendor_dir_name(pkg)
        fonts = [
            (f"package/files/inter-latin-{weight}-normal.woff2", f"{folder}/inter-latin-{weight}-normal.woff2")
            for weight in INTER_WEIGHTS
        ]
        return [("package/LICENSE", f"{folder}/LICENSE"), *fonts]
    return [
        ("package/LICENSE", f"{name}/LICENSE"),
        (f"package/umd/{name}.production.min.js", f"{name}/{name}.production.min.js"),
    ]


def fetch(url, limit):
    if not url.startswith("https://"):
        raise VendorError(f"refusing non-HTTPS URL {url}")
    request = urllib.request.Request(url, headers={"Accept": "application/json, application/octet-stream"})
    with urllib.request.urlopen(request, timeout=DOWNLOAD_TIMEOUT_SECONDS) as response:
        if response.status != 200:
            raise VendorError(f"{url}: HTTP {response.status}")
        if response.geturl() != url:
            raise VendorError(f"{url}: redirected to {response.geturl()}")
        data = response.read(limit + 1)
    if len(data) > limit:
        raise VendorError(f"{url}: response larger than {limit} bytes")
    return data


def write_atomic(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
        os.chmod(tmp, 0o644)
        os.replace(tmp, path)
    except BaseException:
        if os.path.exists(tmp):
            os.unlink(tmp)
        raise


def download(pkg, cache_path):
    meta_url = f"{REGISTRY}/{pkg['name']}/{pkg['version']}"
    meta = json.loads(fetch(meta_url, 4 * 1024 * 1024))
    dist = meta.get("dist") or {}
    if meta.get("name") != pkg["name"] or meta.get("version") != pkg["version"]:
        raise VendorError(f"{meta_url}: unexpected package metadata")
    if dist.get("integrity") != pkg["integrity"]:
        raise VendorError(
            f"{pkg['name']}: registry dist.integrity {dist.get('integrity')!r} differs from the pin; stopping"
        )
    if dist.get("tarball") != pkg["tarball"]:
        raise VendorError(f"{pkg['name']}: registry tarball URL {dist.get('tarball')!r} differs from the pin")
    data = fetch(pkg["tarball"], MAX_DOWNLOAD_BYTES)
    if npm_integrity(data) != pkg["integrity"]:
        raise VendorError(f"{pkg['name']}: downloaded tarball does not match the pinned integrity; stopping")
    write_atomic(cache_path, data)
    print(f"downloaded {pkg['tarball']} -> {cache_path}")
    return data


def load_tarball(pkg, cache_dir, allow_download):
    cache_name = pkg["name"].lstrip("@").replace("/", "-")
    cache_path = cache_dir / f"{cache_name}-{pkg['version']}.tgz"
    if cache_path.is_file():
        data = cache_path.read_bytes()
    elif allow_download:
        data = download(pkg, cache_path)
    else:
        raise VendorError(
            f"{cache_path} is missing. Run once with --download (network) or pass --cache-dir "
            "pointing at a directory holding the tarball."
        )
    if npm_integrity(data) != pkg["integrity"]:
        raise VendorError(f"{cache_path}: tarball does not match the pinned integrity {pkg['integrity']}; stopping")
    return data


def read_members(data, wanted):
    """Return {archive path: bytes} for exactly the wanted regular-file members."""
    found = {}
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for member in archive.getmembers():
            if member.name not in wanted:
                continue
            if member.name in found:
                raise VendorError(f"duplicate archive member {member.name}")
            if not member.isfile():
                raise VendorError(f"archive member {member.name} is not a regular file")
            handle = archive.extractfile(member)
            if handle is None:
                raise VendorError(f"cannot read archive member {member.name}")
            found[member.name] = handle.read()
    missing = sorted(set(wanted) - set(found))
    if missing:
        raise VendorError(f"archive is missing {', '.join(missing)}")
    return found


def build(cache_dir, allow_download):
    provenance = {
        "generatedBy": "vendor/build_vendor.py",
        "packages": {},
    }
    outputs = []
    for pkg in PACKAGES:
        data = load_tarball(pkg, cache_dir, allow_download)
        files = extracted_files(pkg)
        members = read_members(data, [source for source, _ in files])
        entries = []
        for source, relative in files:
            content = members[source]
            outputs.append((VENDOR_DIR / relative, content))
            entries.append({
                "source": source,
                "path": relative,
                "sha512": hashlib.sha512(content).hexdigest(),
            })
        entry = {"dir": pkg["dir"]} if "dir" in pkg else {}
        provenance["packages"][pkg["name"]] = {
            **entry,
            "version": pkg["version"],
            "tarball": pkg["tarball"],
            "integrity": pkg["integrity"],
            "license": pkg.get("license", "MIT"),
            "files": entries,
        }
    # Write only after every package verified, so a failure leaves vendor/ untouched.
    for path, content in outputs:
        write_atomic(path, content)
        print(f"wrote {path.relative_to(VENDOR_DIR.parent)}")
    text = json.dumps(provenance, indent=2) + "\n"
    write_atomic(VENDOR_DIR / "provenance.json", text.encode("utf-8"))
    print(f"wrote {(VENDOR_DIR / 'provenance.json').relative_to(VENDOR_DIR.parent)}")


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument(
        "--download",
        action="store_true",
        help="allow network access to fetch missing tarballs from registry.npmjs.org",
    )
    parser.add_argument(
        "--cache-dir",
        type=Path,
        default=default_cache_dir(),
        help="directory holding <name>-<version>.tgz (scope '@' dropped, '/' as '-') (default: %(default)s)",
    )
    args = parser.parse_args(argv)
    try:
        build(args.cache_dir, args.download)
    except (VendorError, OSError, tarfile.TarError, ValueError) as error:
        print(f"build_vendor: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
