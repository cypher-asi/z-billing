#!/usr/bin/env python3
"""Packaging check for the operator console shell in the Vercel static output.

    python3 tests/operator_packaging.py --static .vercel/output/static
    python3 tests/operator_packaging.py            # self-tests only

scripts/build-vercel-prebuilt.sh stages operator-app/dist into
vercel-static/operator/: index.html plus nine allowlisted assets (five scripts
and styles, four Inter fonts) under one content-addressed version directory
(the SHA-256 of a sha256sum-style manifest of the nine files, sorted by name). This check reads that tree the
way a browser would reach it through the routes in vercel.json:

- /, /operator and /operator/ (GET and HEAD) reach operator/index.html with
  Cache-Control: no-store; everything else, /operator/api/session and
  /operator/api/actions/<id> included, reaches /api/billing.
- Every reference in index.html, every import of a module script and every
  url()/@import of a stylesheet must be a same-origin absolute path that the
  routes serve as an allowlisted fingerprinted asset (immutable caching) from
  a regular file, whose version directory matches the content of the set.
- No inline scripts, inline event handlers, inline styles, <base>, meta
  refresh, non-local URLs, fixture markers or secret-like strings are served.

With --static DIR the package test runs against DIR and fails if DIR is
missing; without --static it is skipped. The self-tests build a synthetic
graph in a temporary directory: the good graph passes and each unsafe
variant fails. Standard library only, no network.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import urljoin, urlsplit

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_CONFIG = ROOT / "vercel.json"

INTER_FONTS = tuple(f"inter-latin-{weight}-normal.woff2" for weight in (400, 500, 600, 700))
ASSETS = (
    "api.js",
    "app.js",
    *INTER_FONTS,
    "react-dom.production.min.js",
    "react.production.min.js",
    "style.css",
)
FIRST_PARTY = ("api.js", "app.js", "style.css")
SHELL_PATH = "/operator/index.html"
ENTRY_PATHS = ("/", "/operator", "/operator/")
BILLING = "/api/billing"
BILLING_PROBES = (
    "/operator/api/session",
    "/operator/api/actions/x",
    "/operator/api/workflows",
    "/operator/index.html",
    "/operator/assets/app.js",
    "/operator/assets/" + "0" * 64 + "/react.LICENSE",
    "/operator/assets/" + "0" * 64 + "/app.js.map",
    "/operator/billing-check",
    "/health",
)
SHELL_CACHE = "no-store"
ASSET_CACHE = "public, max-age=31536000, immutable"
CATCH_ALL = {"src": "/.*", "dest": BILLING}
ORIGIN = "https://shell.invalid"

ASSET_PATH = re.compile(r"/operator/assets/([a-f0-9]{64})/([^/]+)")
VERSION = re.compile(r"[a-f0-9]{64}")
FIXTURE_MARKERS = ("fixture-holder", "Fixture only")
SECRET = re.compile(r"sk_live_|sk_test_|whsec_|PRIVATE KEY")
ABSOLUTE_URL = re.compile(r"[A-Za-z][A-Za-z0-9+.-]*://[^\s'\"`<>()]*")
# XML namespace names are identifiers, never fetched.
NAMESPACE_PREFIX = "http://www.w3.org/"

URL_ATTRIBUTES = {
    "action", "archive", "background", "cite", "codebase", "data", "formaction",
    "href", "icon", "longdesc", "manifest", "ping", "poster", "src", "srcset",
    "xlink:href",
}
SCRIPT_TYPES = {"", "module", "text/javascript", "application/javascript"}

IMPORT_FROM = re.compile(r"\b(?:import|export)\s*[\w$*{}\s,]*?\bfrom\s*(['\"])(.*?)\1")
IMPORT_BARE = re.compile(r"\bimport\s*(['\"])(.*?)\1")
IMPORT_CALL = re.compile(r"\bimport\s*\(")
IMPORT_CALL_LITERAL = re.compile(r"\bimport\s*\(\s*(['\"])([^'\"]*)\1\s*\)")
CSS_URL = re.compile(r"\burl\(\s*(['\"]?)(.*?)\1\s*\)", re.IGNORECASE)
CSS_IMPORT = re.compile(r"@import\s+(['\"])(.*?)\1", re.IGNORECASE)


class PackagingError(Exception):
    pass


def fail(message):
    raise PackagingError(message)


# Routing ---------------------------------------------------------------------


class Router:
    """The subset of Vercel's legacy `routes` that vercel.json may use."""

    def __init__(self, config):
        routes = config.get("routes") if isinstance(config, dict) else None
        if not isinstance(routes, list) or not routes:
            fail("vercel.json has no routes")
        for route in routes:
            if not isinstance(route, dict) or not isinstance(route.get("src"), str):
                fail(f"unsupported route {route!r}")
            if "handle" in route or route.get("continue"):
                fail(f"route {route!r} uses handle/continue; not supported by this check")
            if not isinstance(route.get("dest"), str):
                fail(f"route {route['src']} has no dest")
        if routes[-1] != CATCH_ALL:
            fail(f"the last route must be {CATCH_ALL}, got {routes[-1]!r}")
        self.routes = routes

    @classmethod
    def load(cls, path):
        try:
            return cls(json.loads(Path(path).read_text(encoding="utf-8")))
        except (OSError, ValueError) as error:
            fail(f"cannot read {path}: {error}")

    def resolve(self, path, method="GET"):
        """Return (dest, headers) for the first route matching path and method."""
        for route in self.routes:
            methods = route.get("methods")
            if methods is not None and method not in methods:
                continue
            # Vercel anchors src at both ends.
            match = re.fullmatch(route["src"], path)
            if match is None:
                continue
            dest = re.sub(
                r"\$(\d)",
                lambda m: match.group(int(m.group(1))) or "",
                route["dest"],
            )
            return dest, dict(route.get("headers") or {})
        fail(f"{method} {path} matches no route")


def check_routes(router):
    for path in ENTRY_PATHS:
        for method in ("GET", "HEAD"):
            dest, headers = router.resolve(path, method)
            if dest != SHELL_PATH or headers.get("Cache-Control") != SHELL_CACHE:
                fail(f"{method} {path} must serve {SHELL_PATH} with Cache-Control {SHELL_CACHE}, "
                     f"got {dest} {headers}")
        for method in ("POST", "PUT", "DELETE", "OPTIONS"):
            if router.resolve(path, method)[0] != BILLING:
                fail(f"{method} {path} must route to {BILLING}")
    for path in BILLING_PROBES:
        for method in ("GET", "HEAD", "POST"):
            dest, _ = router.resolve(path, method)
            if dest != BILLING:
                fail(f"{method} {path} must route to {BILLING}, got {dest}")


# Static tree -----------------------------------------------------------------


def lstat_kind(path):
    try:
        mode = os.lstat(path).st_mode
    except FileNotFoundError:
        return None
    if stat.S_ISLNK(mode):
        return "symlink"
    if stat.S_ISDIR(mode):
        return "dir"
    if stat.S_ISREG(mode):
        return "file"
    return "other"


def read_served(static, url_path):
    """Read static/<url_path> refusing symlinks anywhere below static."""
    relative = url_path.lstrip("/").split("/")
    current = static
    for index, part in enumerate(relative):
        if part in ("", ".", ".."):
            fail(f"{url_path} has an empty or dot segment")
        current = current / part
        kind = lstat_kind(current)
        expected = "file" if index == len(relative) - 1 else "dir"
        if kind == "symlink":
            fail(f"{url_path} goes through a symlink ({current})")
        if kind != expected:
            fail(f"{url_path} is not served by a regular file ({current}: {kind})")
    with open(current, "rb") as handle:
        return handle.read()


def manifest_version(files):
    manifest = "".join(
        f"{hashlib.sha256(files[name]).hexdigest()}  {name}\n" for name in sorted(files)
    )
    return hashlib.sha256(manifest.encode("ascii")).hexdigest()


def check_layout(static):
    """Only .gitkeep and operator/{index.html, assets/<version>/<nine>} exist."""
    if lstat_kind(static) != "dir":
        fail(f"{static} is not a directory")
    top = sorted(os.listdir(static))
    if set(top) - {".gitkeep", "operator"} or "operator" not in top:
        fail(f"{static} must hold only .gitkeep and operator/, found {top}")
    if ".gitkeep" in top and lstat_kind(static / ".gitkeep") != "file":
        fail(".gitkeep is not a regular file")
    operator = static / "operator"
    if lstat_kind(operator) != "dir":
        fail("operator/ is not a plain directory")
    if sorted(os.listdir(operator)) != ["assets", "index.html"]:
        fail(f"operator/ must hold only index.html and assets/, found {sorted(os.listdir(operator))}")
    if lstat_kind(operator / "assets") != "dir":
        fail("operator/assets is not a plain directory")
    versions = os.listdir(operator / "assets")
    if len(versions) != 1 or not VERSION.fullmatch(versions[0]):
        fail(f"operator/assets must hold one 64-hex version directory, found {sorted(versions)}")
    version = versions[0]
    names = sorted(os.listdir(operator / "assets" / version))
    if names != sorted(ASSETS):
        fail(f"operator/assets/{version} must hold exactly {sorted(ASSETS)}, found {names}")
    files = {
        name: read_served(static, f"/operator/assets/{version}/{name}") for name in ASSETS
    }
    actual = manifest_version(files)
    if actual != version:
        fail(f"version directory {version} does not match the assets' content ({actual})")
    return version, files


# References ------------------------------------------------------------------


class ShellParser(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.references = []  # (kind, url) with kind in module/script/style/other
        self.errors = []
        self.in_script = False

    def handle_starttag(self, tag, attrs):
        values = {}
        for name, value in attrs:
            name = name.lower()
            values[name] = value
            if name.startswith("on"):
                self.errors.append(f"inline event handler {name} on <{tag}>")
            if name == "style":
                self.errors.append(f"inline style attribute on <{tag}>")
            if name in URL_ATTRIBUTES and value is not None:
                urls = [part.strip().split()[0] for part in value.split(",") if part.strip()] \
                    if name == "srcset" else [value]
                for url in urls:
                    self.references.append((self.kind(tag, values, attrs), url))
        if tag == "script":
            script_type = (values.get("type") or "").strip().lower()
            if script_type not in SCRIPT_TYPES:
                self.errors.append(f"<script type={script_type!r}> is not allowed")
            if not values.get("src"):
                self.errors.append("inline <script> without src")
            self.in_script = True
        elif tag == "style":
            self.errors.append("inline <style> element")
        elif tag == "base":
            self.errors.append("<base> element")
        elif tag == "meta" and (values.get("http-equiv") or "").lower() == "refresh":
            self.errors.append("<meta http-equiv=refresh>")

    def handle_startendtag(self, tag, attrs):
        self.handle_starttag(tag, attrs)
        if tag == "script":
            self.in_script = False

    def handle_endtag(self, tag):
        if tag == "script":
            self.in_script = False

    def handle_data(self, data):
        if self.in_script and data.strip():
            self.errors.append("inline script content")

    @staticmethod
    def kind(tag, values, attrs):
        if tag == "script":
            for name, value in attrs:
                if name.lower() == "type":
                    return "module" if (value or "").strip().lower() == "module" else "script"
            return "script"
        if tag == "link":
            rel = (values.get("rel") or "").lower().split()
            if "modulepreload" in rel:
                return "module"
            if "stylesheet" in rel:
                return "style"
        return "other"


def module_specifiers(source):
    specifiers = [m.group(2) for m in IMPORT_FROM.finditer(source)]
    specifiers += [m.group(2) for m in IMPORT_BARE.finditer(source)]
    for call in IMPORT_CALL.finditer(source):
        literal = IMPORT_CALL_LITERAL.match(source, call.start())
        if literal is None:
            fail("dynamic import() with a non-literal specifier")
        specifiers.append(literal.group(2))
    return specifiers


def css_references(source):
    return [m.group(2) for m in CSS_URL.finditer(source)] + [
        m.group(2) for m in CSS_IMPORT.finditer(source)
    ]


def resolve_reference(router, version, url, base_path, where):
    """Resolve url against base_path; it must route to an allowlisted asset."""
    if not url or url != url.strip() or any(c in url for c in "\\\t\r\n%"):
        fail(f"{where}: reference {url!r} is empty or has whitespace, backslashes or escapes")
    parts = urlsplit(url)
    if parts.scheme or parts.netloc or url.startswith("//"):
        fail(f"{where}: non-local URL {url!r}")
    if parts.query or parts.fragment or "?" in url or "#" in url:
        fail(f"{where}: reference {url!r} has a query or fragment")
    if not url.startswith(("/", "./", "../")):
        fail(f"{where}: reference {url!r} is neither an absolute nor an explicit relative path")
    if url.startswith("/") and any(segment in (".", "..") for segment in url.split("/")):
        fail(f"{where}: reference {url!r} has dot segments")
    joined = urlsplit(urljoin(ORIGIN + base_path, url))
    if f"{joined.scheme}://{joined.netloc}" != ORIGIN:
        fail(f"{where}: reference {url!r} leaves the origin")
    path = joined.path
    for method in ("GET", "HEAD"):
        dest, headers = router.resolve(path, method)
        match = ASSET_PATH.fullmatch(dest)
        if dest != path or match is None or match.group(2) not in ASSETS:
            fail(f"{where}: {url!r} ({path}) does not route to an allowlisted fingerprinted "
                 f"asset (routes to {dest})")
        if headers.get("Cache-Control") != ASSET_CACHE:
            fail(f"{where}: {path} is not served with Cache-Control {ASSET_CACHE}")
    if match.group(1) != version:
        fail(f"{where}: {path} is not under the staged version {version}")
    return match.group(2), path


def scan_content(name, body):
    text = body.decode("utf-8", errors="replace")
    for marker in FIXTURE_MARKERS:
        if marker in text:
            fail(f"{name} contains the fixture marker {marker!r}")
    secret = SECRET.search(text)
    if secret:
        fail(f"{name} contains a secret-like string ({secret.group(0)!r})")
    if name == "index.html" or name in FIRST_PARTY:
        for url in ABSOLUTE_URL.findall(text):
            if not url.startswith(NAMESPACE_PREFIX):
                fail(f"{name} contains the non-local URL {url!r}")
    return text


def check_static(static, config_path=DEFAULT_CONFIG):
    """Check the static output in static; return a one-line summary."""
    static = Path(static)
    router = Router.load(config_path)
    check_routes(router)
    version, files = check_layout(static)

    html = scan_content("index.html", read_served(static, SHELL_PATH))
    for name, body in files.items():
        scan_content(name, body)

    parser = ShellParser()
    parser.feed(html)
    parser.close()
    if parser.errors:
        fail("index.html: " + "; ".join(parser.errors))
    if not parser.references:
        fail("index.html references nothing")

    kinds = {}
    queue = []
    for entry in ENTRY_PATHS:  # the same page is served at all three paths
        for kind, url in parser.references:
            name, path = resolve_reference(router, version, url, entry, f"index.html at {entry}")
            queue.append((kind, name, path))
    if not any(kind == "module" and name == "app.js" for kind, name, _ in queue):
        fail('index.html must load app.js as <script type="module">')

    seen = set()
    while queue:
        kind, name, path = queue.pop()
        expected = {"module": ".js", "script": ".js", "style": ".css"}.get(kind)
        if expected and not name.endswith(expected):
            fail(f"{name} is loaded as {kind}")
        if kinds.setdefault(name, kind) != kind and "other" not in (kind, kinds[name]):
            fail(f"{name} is loaded both as {kinds[name]} and as {kind}")
        if (kind, name) in seen:
            continue
        seen.add((kind, name))
        text = files[name].decode("utf-8", errors="replace")
        if kind == "module":
            children = [("module", spec) for spec in module_specifiers(text)]
        elif kind == "style":
            children = [("other", ref) for ref in css_references(text)]
        else:
            children = []
        for child_kind, url in children:
            child, child_path = resolve_reference(router, version, url, path, name)
            queue.append((child_kind, child, child_path))

    reached = sorted({name for _, name in seen})
    return f"operator shell OK: version {version}, reached {', '.join(reached)}"


# Tests -----------------------------------------------------------------------

STATIC_DIR = None
CONFIG_PATH = DEFAULT_CONFIG

GOOD_INDEX = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'self'">
<title>Operator console</title>
<link rel="stylesheet" href="/operator/assets/style.css">
<script src="/operator/assets/react.production.min.js"></script>
<script src="/operator/assets/react-dom.production.min.js"></script>
<script type="module" src="/operator/assets/app.js"></script>
</head>
<body><div id="root"></div><noscript><p>Needs JavaScript.</p></noscript></body>
</html>
"""
GOOD_FILES = {
    "api.js": "export const SESSION_PATH = '/operator/api/session';\n"
              "export const ACTIONS_PATH = '/operator/api/actions/';\n",
    "app.js": "import { SESSION_PATH } from './api.js';\n"
              "const el = React.createElement('svg', { xmlns: 'http://www.w3.org/2000/svg' });\n"
              "ReactDOM.createRoot(document.getElementById('root')).render(el);\n",
    "react-dom.production.min.js": "/** @license React */ var x='https://reactjs.org/docs/error-decoder.html';\n"
                                   "/*! MIT License */\n",
    "react.production.min.js": "/** @license React */ var React={};\n/*! MIT License */\n",
    "style.css": "body { margin: 0; }\n" + "".join(
        f"@font-face {{ font-family: 'Inter'; src: url(./{name}) format('woff2'); }}\n"
        for name in INTER_FONTS
    ),
    **{name: f"wOF2 {name}\n" for name in INTER_FONTS},
}


def write_static(root, index=GOOD_INDEX, files=None, version=None, extra=None):
    """Stage a synthetic shell the way build-vercel-prebuilt.sh does."""
    files = {name: body.encode("utf-8") for name, body in {**GOOD_FILES, **(files or {})}.items()}
    version = version or manifest_version(files)
    static = Path(root) / "static"
    assets = static / "operator" / "assets" / version
    assets.mkdir(parents=True)
    (static / ".gitkeep").write_bytes(b"")
    (static / "operator" / "index.html").write_text(
        index.replace("/operator/assets/", f"/operator/assets/{version}/"), encoding="utf-8"
    )
    for name, body in files.items():
        (assets / name).write_bytes(body)
    for relative, body in (extra or {}).items():
        path = static / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body, encoding="utf-8")
    return static, version


class SyntheticGraphTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="operator-packaging-")
        self.addCleanup(shutil.rmtree, self.tmp)

    def stage(self, **kwargs):
        return write_static(self.tmp, **kwargs)

    def assertRejected(self, pattern, config=DEFAULT_CONFIG, **kwargs):
        static, _ = self.stage(**kwargs)
        with self.assertRaisesRegex(PackagingError, pattern):
            check_static(static, config)

    def config_variant(self, routes):
        path = Path(self.tmp) / "vercel.json"
        config = json.loads(DEFAULT_CONFIG.read_text(encoding="utf-8"))
        config["routes"] = routes
        path.write_text(json.dumps(config), encoding="utf-8")
        return path

    def test_good_graph_passes(self):
        static, version = self.stage()
        summary = check_static(static)
        self.assertIn(version, summary)
        for name in ASSETS:
            self.assertIn(name, summary)

    def test_inline_script_rejected(self):
        self.assertRejected("inline script", index=GOOD_INDEX.replace(
            "</head>", "<script>alert(1)</script></head>"))

    def test_inline_handler_rejected(self):
        self.assertRejected("event handler", index=GOOD_INDEX.replace(
            "<body>", '<body onload="go()">'))

    def test_inline_style_rejected(self):
        self.assertRejected("inline <style>", index=GOOD_INDEX.replace(
            "</head>", "<style>body{}</style></head>"))

    def test_javascript_url_rejected(self):
        self.assertRejected("non-local URL", index=GOOD_INDEX.replace(
            "<body>", '<body><a href="javascript:go()">x</a>'))

    def test_external_script_rejected(self):
        self.assertRejected("non-local URL", index=GOOD_INDEX.replace(
            "</head>", '<script src="https://cdn.example/react.js"></script></head>'))

    def test_protocol_relative_rejected(self):
        self.assertRejected("non-local URL", index=GOOD_INDEX.replace(
            "</head>", '<link rel="stylesheet" href="//cdn.example/x.css"></head>'))

    def test_external_url_text_rejected(self):
        self.assertRejected("non-local URL", files={
            "api.js": GOOD_FILES["api.js"] + "fetch('https://api.example/x');\n"})

    def test_unversioned_reference_rejected(self):
        static, version = self.stage()
        index = static / "operator" / "index.html"
        index.write_text(index.read_text().replace(f"{version}/app.js", "app.js"))
        with self.assertRaisesRegex(PackagingError, "does not route to an allowlisted"):
            check_static(static)

    def test_relative_html_reference_rejected(self):
        static, version = self.stage()
        index = static / "operator" / "index.html"
        index.write_text(index.read_text().replace(
            f'"/operator/assets/{version}/app.js"', f'"./assets/{version}/app.js"'))
        with self.assertRaisesRegex(PackagingError, "does not route to an allowlisted"):
            check_static(static)

    def test_license_reference_rejected(self):
        self.assertRejected("does not route to an allowlisted", index=GOOD_INDEX.replace(
            "</head>", '<link rel="license" href="/operator/assets/react.LICENSE"></head>'))

    def test_other_version_rejected(self):
        self.assertRejected("does not route to an allowlisted|not under the staged version",
                            files={"app.js": "import './api.js';\nimport '/operator/assets/"
                                             + "f" * 64 + "/api.js';\n"})

    def test_tampered_asset_rejected(self):
        static, version = self.stage()
        (static / "operator" / "assets" / version / "app.js").write_text(
            GOOD_FILES["app.js"] + "// changed\n")
        with self.assertRaisesRegex(PackagingError, "does not match the assets' content"):
            check_static(static)

    def test_wrong_version_directory_rejected(self):
        self.assertRejected("does not match the assets' content", version="a" * 64)

    def test_extra_asset_rejected(self):
        static, version = self.stage()
        (static / "operator" / "assets" / version / "react.LICENSE").write_text("MIT")
        with self.assertRaisesRegex(PackagingError, "must hold exactly"):
            check_static(static)

    def test_fixture_server_copy_rejected(self):
        self.assertRejected("must hold only", extra={"operator/fixture-server.mjs": "x"})

    def test_source_copy_rejected(self):
        self.assertRejected("must hold only", extra={"operator-app/src/index.html": "x"})

    def test_symlink_rejected(self):
        static, version = self.stage()
        target = static / "operator" / "assets" / version / "style.css"
        moved = Path(self.tmp) / "style.css"
        target.rename(moved)
        target.symlink_to(moved)
        with self.assertRaisesRegex(PackagingError, "symlink"):
            check_static(static)

    def test_fixture_markers_rejected(self):
        for marker in FIXTURE_MARKERS:
            with self.subTest(marker=marker):
                shutil.rmtree(Path(self.tmp) / "static", ignore_errors=True)
                self.assertRejected("fixture marker", files={
                    "app.js": GOOD_FILES["app.js"] + f"const label = '{marker}';\n"})

    def test_secrets_rejected(self):
        for secret in ("sk_" + "live_abc", "sk_" + "test_abc", "wh" + "sec_abc",
                       "-----BEGIN " + "PRIVATE KEY-----"):
            with self.subTest(secret=secret[:6]):
                shutil.rmtree(Path(self.tmp) / "static", ignore_errors=True)
                self.assertRejected("secret-like", files={
                    "react.production.min.js": GOOD_FILES["react.production.min.js"] + secret})

    def test_bare_import_rejected(self):
        self.assertRejected("neither an absolute", files={
            "app.js": "import React from 'react';\n"})

    def test_unversioned_module_import_rejected(self):
        self.assertRejected("does not route to an allowlisted", files={
            "app.js": "import { SESSION_PATH } from '/operator/assets/api.js';\n"})

    def test_external_module_import_rejected(self):
        self.assertRejected("non-local URL", files={
            "app.js": "export * from 'https://cdn.example/m.js';\n"})

    def test_dynamic_import_rejected(self):
        self.assertRejected("non-literal", files={
            "app.js": "const name = './api.js';\nimport(name);\n"})

    def test_css_external_url_rejected(self):
        self.assertRejected("non-local URL", files={
            "style.css": "body { background: url(https://img.example/x.png); }\n"})

    def test_css_unknown_asset_rejected(self):
        self.assertRejected("does not route to an allowlisted", files={
            "style.css": "@import './font.css';\n"})

    def test_unlisted_font_rejected(self):
        self.assertRejected("does not route to an allowlisted", files={
            "style.css": GOOD_FILES["style.css"]
            + "@font-face { src: url(./inter-latin-800-normal.woff2); }\n"})

    def test_font_loaded_as_script_rejected(self):
        self.assertRejected("is loaded as script", index=GOOD_INDEX.replace(
            "</head>", '<script src="/operator/assets/inter-latin-400-normal.woff2"></script></head>'))

    def test_missing_module_entry_rejected(self):
        self.assertRejected("app.js as <script type=\"module\">", index=GOOD_INDEX.replace(
            ' type="module"', ""))

    def test_api_routed_to_static_rejected(self):
        routes = json.loads(DEFAULT_CONFIG.read_text(encoding="utf-8"))["routes"]
        config = self.config_variant(
            [{"src": "^/operator/api/.*$", "dest": "/operator/index.html"}] + routes)
        self.assertRejected("/operator/api/session must route to /api/billing", config=config)

    def test_wide_asset_route_rejected(self):
        routes = json.loads(DEFAULT_CONFIG.read_text(encoding="utf-8"))["routes"]
        config = self.config_variant(
            routes[:1] + [{"src": "^/operator/(.*)$", "dest": "/operator/$1",
                           "headers": {"Cache-Control": ASSET_CACHE}}] + routes[1:])
        self.assertRejected("must route to /api/billing", config=config)

    def test_catch_all_not_last_rejected(self):
        routes = json.loads(DEFAULT_CONFIG.read_text(encoding="utf-8"))["routes"]
        config = self.config_variant([routes[-1]] + routes[:-1])
        self.assertRejected("last route", config=config)

    def test_shell_cache_header_required(self):
        routes = json.loads(DEFAULT_CONFIG.read_text(encoding="utf-8"))["routes"]
        routes[0] = {key: value for key, value in routes[0].items() if key != "headers"}
        self.assertRejected("Cache-Control no-store", config=self.config_variant(routes))

    def test_build_script_stage_passes(self):
        """The staging step of build-vercel-prebuilt.sh produces what this check accepts."""
        dist = Path(self.tmp) / "dist"
        (dist / "assets").mkdir(parents=True)
        (dist / "index.html").write_text(GOOD_INDEX, encoding="utf-8")
        for name, body in GOOD_FILES.items():
            (dist / "assets" / name).write_text(body.replace("/*! MIT License */\n", ""))
        for name in ("react.LICENSE", "react-dom.LICENSE"):
            (dist / "assets" / name).write_text("MIT License\n\nCopyright (c) Meta */ x\n")
        (dist / "assets" / "app.js.map").write_text("{}")
        static = Path(self.tmp) / "static"
        static.mkdir()
        version = run_script_stage(dist, static / "operator")
        self.assertIn(version, check_static(static))
        react = (static / "operator" / "assets" / version / "react.production.min.js").read_text()
        self.assertTrue(react.endswith("/*! MIT License\n\nCopyright (c) Meta *\\/ x */\n"))

    def test_build_script_stage_refuses_symlinks(self):
        dist = Path(self.tmp) / "dist"
        (dist / "assets").mkdir(parents=True)
        (dist / "index.html").write_text(GOOD_INDEX, encoding="utf-8")
        for name, body in GOOD_FILES.items():
            (dist / "assets" / name).write_text(body)
        for name in ("react.LICENSE", "react-dom.LICENSE"):
            (dist / "assets" / name).write_text("MIT License\n")
        (dist / "assets" / "app.js").unlink()
        (dist / "assets" / "app.js").symlink_to(dist / "assets" / "api.js")
        (Path(self.tmp) / "static").mkdir()
        with self.assertRaisesRegex(PackagingError, "symlink"):
            run_script_stage(dist, Path(self.tmp) / "static" / "operator")


def script_stage_source():
    """The Python staging heredoc embedded in scripts/build-vercel-prebuilt.sh."""
    script = (ROOT / "scripts" / "build-vercel-prebuilt.sh").read_text(encoding="utf-8")
    start = script.index("vercel-static/operator <<'PY'\n") + len("vercel-static/operator <<'PY'\n")
    return script[start:script.index("\nPY\n", start) + 1]


def run_script_stage(dist, dest):
    """Run the build script's staging step on dist; return the version it printed."""
    result = subprocess.run(
        [sys.executable, "-", str(dist), str(dest)],
        input=script_stage_source(), capture_output=True, text=True, check=False,
    )
    if result.returncode != 0:
        fail(result.stderr.strip() or f"staging exited with {result.returncode}")
    return result.stdout.strip()


class PackageTest(unittest.TestCase):
    def test_package(self):
        if STATIC_DIR is None:
            self.skipTest("no --static DIR given")
        if not Path(STATIC_DIR).is_dir():
            self.fail(f"--static {STATIC_DIR} is not a directory")
        try:
            print(check_static(Path(STATIC_DIR), CONFIG_PATH), file=sys.stderr)
        except PackagingError as error:
            self.fail(f"{STATIC_DIR}: {error}")


def main(argv):
    global STATIC_DIR, CONFIG_PATH
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0], add_help=False)
    parser.add_argument("--static", metavar="DIR")
    parser.add_argument("--vercel-json", metavar="PATH", default=str(DEFAULT_CONFIG))
    args, rest = parser.parse_known_args(argv[1:])
    STATIC_DIR = args.static
    CONFIG_PATH = Path(args.vercel_json)
    unittest.main(argv=[argv[0]] + rest)


if __name__ == "__main__":
    main(sys.argv)
