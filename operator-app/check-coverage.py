#!/usr/bin/env python3
"""Check that operator-app/workflows.json covers every mounted ingress route.

Walks the axum router built by `create_router` in
crates/z-billing-service/src/routes.rs, following `.route(...)` method
chains (`get(a).post(b)`, fully qualified `axum::routing::get`, and helper
functions that return a MethodRouter), `.nest(prefix, ...)` and
`.merge(...)`, `let` bindings and router-returning functions in other
modules (compat/*, handlers/catalog.rs, handlers/operator.rs, handlers/operator_console.rs,
handlers/operator_session.rs, handlers/operator_sign_in.rs,
handlers/stripe_test.rs). Routers that are mounted only
when a runtime gate passes (an early `return Router::new()`) are counted:
they are ingress whenever the gate is configured. `#[cfg(test)]` modules
are skipped, so test-only routers are not ingress. A route path may be a
string literal or a `&str` constant, bare or through a module path
(`checkout_pages::PORTAL_RETURN_PATH`).

Then verifies that every declared METHOD /path is listed in some
workflow's `routes`, that no cataloged route is stale, and that every
non-test `.route(` call site in the scanned files was reached from
`create_router` (so a parser gap cannot silently hide a route).

Prints "<n> workflows; <d> declared ingress method+paths; <c> cataloged"
and exits nonzero on any mismatch. Standard library only.
"""

import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
SRC = ROOT / "crates" / "z-billing-service" / "src"
CATALOG = HERE / "workflows.json"

METHODS = {"get", "post", "put", "patch", "delete", "head", "options", "trace"}
IGNORED_CHAIN = {"layer", "route_layer", "with_state"}
KINDS = {"read", "write", "protocol", "blocked"}
ROUTE_FORMAT = re.compile(r"^(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|TRACE) (/[A-Za-z0-9_\-/:.]*)$")
IDENT = r"[A-Za-z_][A-Za-z0-9_]*"


class ParseError(Exception):
    pass


# ---------------------------------------------------------------------------
# Lexing helpers: skip strings, raw strings, char literals and comments.
# ---------------------------------------------------------------------------

def skip_literal(text, i):
    """If a string/char literal or comment starts at i, return the index after it."""
    c = text[i]
    if text.startswith("//", i):
        end = text.find("\n", i)
        return len(text) if end < 0 else end + 1
    if text.startswith("/*", i):
        depth, j = 0, i
        while j < len(text):
            if text.startswith("/*", j):
                depth, j = depth + 1, j + 2
            elif text.startswith("*/", j):
                depth, j = depth - 1, j + 2
                if depth == 0:
                    return j
            else:
                j += 1
        raise ParseError("unterminated block comment")
    m = re.compile(r'b?r(#*)"').match(text, i)
    if m and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
        close = '"' + m.group(1)
        end = text.find(close, m.end())
        if end < 0:
            raise ParseError("unterminated raw string")
        return end + len(close)
    if c == '"' or (c == "b" and text.startswith('b"', i) and (i == 0 or not text[i - 1].isalnum())):
        j = i + (2 if c == "b" else 1)
        while j < len(text):
            if text[j] == "\\":
                j += 2
            elif text[j] == '"':
                return j + 1
            else:
                j += 1
        raise ParseError("unterminated string")
    if c == "'":
        m = re.compile(r"'(\\(x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]+\}|.)|[^\\'])'").match(text, i)
        if m:
            return m.end()
    return None


def matching(text, i):
    """text[i] is an opening bracket; return the index of its closing bracket."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    stack = [pairs[text[i]]]
    j = i + 1
    while j < len(text):
        skipped = skip_literal(text, j)
        if skipped is not None:
            j = skipped
            continue
        c = text[j]
        if c in pairs:
            stack.append(pairs[c])
        elif c in ")]}":
            if c != stack.pop():
                raise ParseError(f"unbalanced {c!r}")
            if not stack:
                return j
        j += 1
    raise ParseError("unbalanced brackets")


def split_top(text, sep):
    """Split on sep at bracket depth 0, outside literals."""
    parts, start, j = [], 0, 0
    while j < len(text):
        skipped = skip_literal(text, j)
        if skipped is not None:
            j = skipped
            continue
        c = text[j]
        if c in "([{":
            j = matching(text, j) + 1
            continue
        if c == sep:
            parts.append(text[start:j])
            start = j + 1
        j += 1
    parts.append(text[start:])
    return parts


def strip_comments(text):
    out, j, start = [], 0, 0
    while j < len(text):
        if text.startswith("//", j) or text.startswith("/*", j):
            out.append(text[start:j])
            j = skip_literal(text, j)
            out.append(" ")
            start = j
            continue
        skipped = skip_literal(text, j)
        j = skipped if skipped is not None else j + 1
    out.append(text[start:])
    return "".join(out)


CONST_RE = r"\bconst\s+{}\s*:\s*&(?:'static\s+)?str\s*=\s*(\"[^\"\\]*\")\s*;"


def string_literal(expr, source=None, project=None):
    """The path a string literal or a `&str` constant names.

    A bare constant is looked up in `source`; a path such as
    `checkout_pages::PORTAL_RETURN_PATH` in the module it names, resolved
    through `project` (crate::, super::, self:: or a module `source` imports
    with `use`)."""
    expr = expr.strip()
    path = r"(?:" + IDENT + r"::)*" + IDENT
    if source is not None and re.fullmatch(path, expr):
        segments = expr.split("::")
        name = segments[-1]
        if len(segments) == 1:
            files = [source]
        elif project is not None:
            files = [project.source(f) for f in project.files_for(segments[:-1], source.path)]
        else:
            files = []
        for f in files:
            const = re.search(CONST_RE.format(re.escape(name)), f.text)
            if const:
                expr = const.group(1)
                break
    m = re.fullmatch(r'"([^"\\]*)"', expr)
    if not m:
        raise ParseError(f"expected a plain string literal path, got {expr[:60]!r}")
    return m.group(1)


def use_paths(text):
    """Map each name a file imports with `use` to its full path."""
    found = {}
    for m in re.finditer(r"\buse\s+([^;]+);", text):
        decl = re.sub(r"\s*(::|[{},])\s*", r"\1", re.sub(r"\s+", " ", m.group(1)).strip())
        brace = re.fullmatch(r"(.*)::\{(.*)\}", decl)
        items = [brace.group(1) + "::" + item for item in brace.group(2).split(",") if item] if brace else [decl]
        for item in items:
            alias = re.fullmatch(r"(.*) as (" + IDENT + r")", item)
            full, short = (alias.group(1), alias.group(2)) if alias else (item, item.split("::")[-1])
            if "{" not in full and short not in ("self", "*"):
                found[short] = full
    return found


# ---------------------------------------------------------------------------
# Source model.
# ---------------------------------------------------------------------------

class Source:
    """One Rust file with #[cfg(test)] items blanked out."""

    def __init__(self, path):
        self.path = path
        raw = strip_comments(path.read_text(encoding="utf-8"))
        self.test_modules = set()
        text = raw
        for m in list(re.finditer(r"#\[cfg\(test\)\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(" + IDENT + r")\s*([;{])", raw)):
            self.test_modules.add(m.group(1))
            if m.group(2) == "{":
                brace = m.end() - 1
                end = matching(raw, brace)
                text = text[: m.start()] + " " * (end + 1 - m.start()) + text[end + 1:]
        self.text = text

    def functions(self):
        """Map fn name -> body text (without braces)."""
        found = {}
        for m in re.finditer(r"\bfn\s+(" + IDENT + r")\s*(?:<[^>{]*>)?\s*\(", self.text):
            paren = m.end() - 1
            j = matching(self.text, paren) + 1
            brace = self.text.find("{", j)
            semi = self.text.find(";", j)
            if brace < 0 or (0 <= semi < brace):
                continue
            end = matching(self.text, brace)
            found.setdefault(m.group(1), (self.text[brace + 1:end], brace + 1))
        return found


class Project:
    def __init__(self, src):
        self.src = src
        self.sources = {}
        self.reached_sites = set()
        self.conditional = set()

    def source(self, path):
        if path not in self.sources:
            self.sources[path] = Source(path)
        return self.sources[path]

    def module_files(self, module):
        """crate::a::b -> candidate files for module a::b (incl. child modules)."""
        parts = module.split("::")
        base = self.src.joinpath(*parts)
        files = []
        for candidate in (base.with_suffix(".rs"), base / "mod.rs"):
            if candidate.is_file():
                files.append(candidate)
        if base.is_dir():
            parent_tests = set()
            for f in files:
                parent_tests |= self.source(f).test_modules
            for child in sorted(base.glob("*.rs")):
                if child.name != "mod.rs" and child.stem not in parent_tests:
                    files.append(child)
        return files

    def files_for(self, module, current):
        """Candidate files for module path segments used in file `current`."""
        module = list(module)
        if module[0] == "crate":
            module = module[1:]
        elif module[0] in ("super", "self"):
            rel = current.relative_to(self.src).with_suffix("")
            anchor = list(rel.parts[:-1]) if rel.name != "mod" else list(rel.parts[:-2])
            if module[0] == "self":
                anchor = list(rel.parts) if rel.name != "mod" else list(rel.parts[:-1])
            module = anchor + module[1:]
        else:
            imported = use_paths(self.source(current).text).get(module[0], "")
            if imported.startswith("crate::"):
                module = imported.split("::")[1:] + module[1:]
        return self.module_files("::".join(module))

    def resolve_fn(self, call_path, current):
        """Return (body, offset, file) for a function referenced from file `current`."""
        segments = [s for s in call_path.split("::") if s]
        name = segments[-1]
        files = [current] if len(segments) == 1 else self.files_for(segments[:-1], current)
        for f in files:
            fns = self.source(f).functions()
            if name in fns:
                body, offset = fns[name]
                return body, offset, f
        raise ParseError(f"cannot resolve function {call_path} from {current.relative_to(ROOT)}")


# ---------------------------------------------------------------------------
# Expression evaluation.
# ---------------------------------------------------------------------------

def parse_chain(expr):
    """Split `head(args).a(x).b(y)` into (head_name, head_args, [(name, args), ...]).

    head_args is None when the head is a bare path (a variable)."""
    expr = expr.strip()
    m = re.match(r"((?:" + IDENT + r"::)*" + IDENT + r")\s*", expr)
    if not m:
        raise ParseError(f"cannot parse expression {expr[:60]!r}")
    head, j = m.group(1), m.end()
    head_args = None
    if j < len(expr) and expr[j] == "(":
        end = matching(expr, j)
        head_args = (expr[j + 1:end], j + 1)
        j = end + 1
    calls = []
    while j < len(expr):
        rest = expr[j:]
        ws = len(rest) - len(rest.lstrip())
        j += ws
        if j >= len(expr):
            break
        cm = re.compile(r"\.\s*(" + IDENT + r")\s*\(").match(expr, j)
        if not cm:
            raise ParseError(f"unexpected text in chain: {expr[j:j + 60]!r}")
        open_paren = cm.end() - 1
        end = matching(expr, open_paren)
        calls.append((cm.group(1), expr[open_paren + 1:end], open_paren + 1))
        j = end + 1
    return head, head_args, calls


def tail_and_locals(body):
    """Return (tail_expression, {let_name: expr}, has_early_empty_return)."""
    statements = split_top(body, ";")
    lets = {}
    for stmt in statements[:-1]:
        lm = re.match(r"\s*let\s+(?:mut\s+)?(" + IDENT + r")\s*(?::[^=]+)?=\s*(.*)$", stmt, re.S)
        if lm:
            lets[lm.group(1)] = lm.group(2)
    tail = statements[-1].strip()
    early = re.search(r"\breturn\s+(?:axum::)?Router::new\(\s*\)", body) is not None
    return tail, lets, early


class Evaluator:
    def __init__(self, project):
        self.project = project

    def method_router(self, expr, file, depth=0):
        """Return the set of HTTP methods of a MethodRouter expression."""
        if depth > 10:
            raise ParseError("method router recursion too deep")
        head, head_args, calls = parse_chain(expr)
        name = head.split("::")[-1]
        methods = set()
        if name in METHODS and head_args is not None and (
            head == name or head.endswith("routing::" + name)
        ):
            methods.add(name.upper())
        elif head_args is not None:
            body, _, f = self.project.resolve_fn(head, file)
            tail, _, _ = tail_and_locals(body)
            methods |= self.method_router(tail, f, depth + 1)
        else:
            raise ParseError(f"unsupported method router {expr.strip()[:60]!r}")
        for call, _, _ in calls:
            if call in METHODS:
                methods.add(call.upper())
            elif call in IGNORED_CHAIN:
                continue
            else:
                raise ParseError(f"unsupported method-router call .{call}(...)")
        return methods

    def router(self, expr, file, base_offset, lets, conditional=False, depth=0):
        """Return {(METHOD, path): conditional} for a Router expression."""
        if depth > 20:
            raise ParseError("router recursion too deep")
        expr_stripped = expr.lstrip()
        base_offset += len(expr) - len(expr_stripped)
        expr = expr_stripped.rstrip()
        head, head_args, calls = parse_chain(expr)
        routes = {}
        if head.split("::")[-1] == "new" and head.endswith("Router::new"):
            pass
        elif head_args is None and head in lets:
            let_expr, let_offset = lets[head]
            routes.update(self.router(let_expr, file, let_offset, lets, conditional, depth + 1))
        elif head_args is not None:
            body, offset, f = self.project.resolve_fn(head, file)
            routes.update(self.function_router(body, offset, f, conditional, depth + 1))
        else:
            raise ParseError(f"cannot resolve router {head!r} in {file.relative_to(ROOT)}")

        for name, args, args_offset in calls:
            abs_offset = base_offset + args_offset
            if name == "route":
                path_expr, method_expr = split_args(args, 2)
                path = string_literal(path_expr, self.project.source(file), self.project)
                self.project.reached_sites.add((file, abs_offset))
                for method in self.method_router(method_expr, file):
                    add(routes, (method, path), conditional)
            elif name == "nest":
                prefix_expr, inner = split_args(args, 2)
                prefix = string_literal(prefix_expr, self.project.source(file), self.project)
                inner_offset = abs_offset + args.index(inner)
                for (method, path), cond in self.router(inner, file, inner_offset, lets, conditional, depth + 1).items():
                    add(routes, (method, prefix if path == "/" else prefix.rstrip("/") + path), cond)
            elif name == "merge":
                (inner,) = split_args(args, 1)
                inner_offset = abs_offset + args.index(inner)
                for key, cond in self.router(inner, file, inner_offset, lets, conditional, depth + 1).items():
                    add(routes, key, cond)
            elif name in IGNORED_CHAIN:
                continue
            else:
                raise ParseError(f"unsupported router call .{name}(...) in {file.relative_to(ROOT)}")
        return routes

    def function_router(self, body, offset, file, conditional, depth):
        tail, lets, early = tail_and_locals(body)
        let_map = {}
        for name, let_expr in lets.items():
            let_map[name] = (let_expr, offset + body.index(let_expr))
        tail_offset = offset + body.rindex(tail)
        return self.router(tail, file, tail_offset, let_map, conditional or early, depth)


def split_args(args, count):
    parts = [p for p in split_top(args, ",") if p.strip()]
    if len(parts) != count:
        raise ParseError(f"expected {count} argument(s), got {len(parts)}: {args.strip()[:60]!r}")
    return [p.strip() for p in parts]


def add(routes, key, conditional):
    if key in routes:
        raise ParseError(f"route declared twice: {key[0]} {key[1]}")
    routes[key] = conditional


def is_test_module(project, f):
    """True when f (or an ancestor module) is declared `#[cfg(test)] mod name;`."""
    module = f.parent if f.name == "mod.rs" else f.with_suffix("")
    while module != SRC and module.parent != module:
        parent_dir = module.parent
        for parent in (parent_dir.with_suffix(".rs"), parent_dir / "mod.rs", parent_dir / "lib.rs"):
            if parent.is_file() and module.name in project.source(parent).test_modules:
                return True
        module = parent_dir
    return False


def axum_path(path):
    if not path.startswith("/"):
        raise ParseError(f"route path must start with '/': {path!r}")
    return path


# ---------------------------------------------------------------------------
# Main.
# ---------------------------------------------------------------------------

def declared_routes(project):
    routes_rs = SRC / "routes.rs"
    body, offset, f = project.resolve_fn("create_router", routes_rs)
    evaluator = Evaluator(project)
    routes = evaluator.function_router(body, offset, f, False, 0)

    # Every non-test `.route(` call in the scanned files must have been reached.
    scanned = [routes_rs] + [SRC / "handlers" / f for f in ("catalog.rs", "operator.rs", "operator_console.rs", "operator_session.rs", "operator_sign_in.rs", "stripe_test.rs")]
    for f in sorted((SRC / "compat").rglob("*.rs")):
        if not is_test_module(project, f):
            scanned.append(f)
    unreached = []
    for f in scanned:
        src = project.source(f)
        for m in re.finditer(r"\.\s*route\s*\(", src.text):
            if (f, m.end()) not in project.reached_sites:
                line = src.text.count("\n", 0, m.start()) + 1
                unreached.append(f"{f.relative_to(ROOT)}:{line}")
    return {(m, axum_path(p)): c for (m, p), c in routes.items()}, unreached


def load_catalog(errors):
    try:
        workflows = json.loads(CATALOG.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        errors.append(f"cannot read {CATALOG.name}: {exc}")
        return [], {}
    if not isinstance(workflows, list):
        errors.append("catalog is not a JSON array")
        return [], {}
    cataloged, ids = {}, set()
    for index, item in enumerate(workflows):
        where = f"workflow #{index}"
        if not isinstance(item, dict):
            errors.append(f"{where} is not an object")
            continue
        wid = item.get("id")
        if not isinstance(wid, str) or not re.fullmatch(r"[a-z0-9-]+", wid):
            errors.append(f"{where} has an invalid id")
            continue
        if wid in ids:
            errors.append(f"duplicate workflow id {wid}")
        ids.add(wid)
        expected = {"id", "title", "category", "kind", "description", "evidence", "routes"}
        if set(item) != expected:
            errors.append(f"{wid}: keys must be exactly {sorted(expected)}")
        if item.get("kind") not in KINDS:
            errors.append(f"{wid}: unknown kind {item.get('kind')!r}")
        for field in ("title", "category", "description", "evidence"):
            if not isinstance(item.get(field), str) or not item[field].strip():
                errors.append(f"{wid}: missing {field}")
        routes = item.get("routes")
        if not isinstance(routes, list):
            errors.append(f"{wid}: routes must be an array")
            continue
        for route in routes:
            m = ROUTE_FORMAT.match(route) if isinstance(route, str) else None
            if not m:
                errors.append(f"{wid}: malformed route {route!r} (want 'METHOD /path')")
                continue
            key = (m.group(1), m.group(2))
            if key in cataloged:
                errors.append(f"{route} is cataloged twice ({cataloged[key]} and {wid})")
            cataloged[key] = wid
    return workflows, cataloged


def main():
    errors = []
    project = Project(SRC)
    try:
        declared, unreached = declared_routes(project)
    except ParseError as exc:
        print(f"error: could not parse router declarations: {exc}", file=sys.stderr)
        return 2
    for site in unreached:
        errors.append(f"route declaration not reached from create_router: {site}")
    workflows, cataloged = load_catalog(errors)

    for key in sorted(declared):
        if key not in cataloged:
            note = " (conditionally mounted)" if declared[key] else ""
            errors.append(f"uncataloged ingress route: {key[0]} {key[1]}{note}")
    for key in sorted(cataloged):
        if key not in declared:
            errors.append(f"stale catalog route in {cataloged[key]}: {key[0]} {key[1]}")

    for error in errors:
        print(f"error: {error}", file=sys.stderr)
    print(f"{len(workflows)} workflows; {len(declared)} declared ingress method+paths; {len(cataloged)} cataloged")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
