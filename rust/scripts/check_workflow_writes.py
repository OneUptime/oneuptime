#!/usr/bin/env python3
"""Finds the writes OneUptime makes with SQL of its own that tell no workflow (#17122).

A workflow can start when a record is created, changed or deleted. `PgService` starts the
workflows of each write made through it. A write made around it, with plain SQL, starts none
unless its writer says what it wrote, by one of the shared calls of
`rust/crates/ou-db-pg/src/service/direct_writes.rs`: `announce_insert`, `announce_update`,
`announce_upsert`, `announce_delete`, or `announce_bookkeeping` for what only the workflows that
watch it should hear; or it makes an update by `make_update`, or by `write_found` of `found_out.rs`
beside it, which tell of it, or between the two reads of a `FoundOut`. Forgetting it leaves the
workflow enabled and silent, and nobody is told.

This check reads the production Rust of both editions for plain `INSERT`, `UPDATE` and `DELETE`
statements on the tables workflows can wait for (`enableWorkflow` in the schema). It fails on one

- that is not followed, in the same function, by the shared call for it, or by a call of a
  function of the crate that makes it, and is no part of `make_update` or `write_found`;
- and is not on the list of the writes that need none,
  `rust/scripts/writes_that_start_no_workflow.txt`.

An entry of the list that matches no such write any more is only pointed out, and only when
nothing fails: whoever takes the write away need not know of the list.

An entry names the file, the function, what it writes, and why no workflow starts:

    rust/crates/ou-example/src/store.rs
      stamp_last_seen: UPDATE Service - Node writes it without hooks (ServiceService.updateLastSeen)
      close_rows: UPDATE Alert - told by close_alerts

`told by` a function says that the caller makes the shared call once the write is committed; the
check looks that it does. A statement whose table is filled in (`UPDATE "{table}"`) is named by
what the source says. A statement kept in a constant counts where the constant is used. An entry
stands for one statement: a table is named as often as the function has such statements.

Modes:
  (none)        Runs the check.
  --unlisted    Prints the writes that are neither told of nor listed, as entries to complete.
  --self-test   Runs the unit tests of this script first.

Needs Python 3.8 or later and no third-party packages.
"""

import argparse
import gzip
import json
import os
import pathlib
import re
import sys
from typing import Dict, Iterable, List, NamedTuple, Optional, Sequence, Set, Tuple

LIST_PATH = "rust/scripts/writes_that_start_no_workflow.txt"
SCHEMA_PATH = "rust/schema-ir"
SOURCE_ROOTS = ("rust/crates", "rust/bins", "ee/Rust")

# Not writers of records: PgService itself with the calls that tell of a write, the migrations
# that bring a database to a new version, and the tools that copy or repair one.
SKIPPED_PATHS = (
    "rust/crates/ou-app/src/data_migration_domain",
    "rust/crates/ou-db-ch/",
    "rust/crates/ou-db-pg/src/bridge",
    "rust/crates/ou-db-pg/src/query.rs",
    "rust/crates/ou-db-pg/src/service/",
    "rust/crates/ou-ops/",
    "rust/crates/ou-setup/src/key_check.rs",
    "rust/crates/ou-setup/src/migrations",
)
SKIPPED_DIRS = frozenset({"tests", "benches", "examples", "target"})

INSERT, UPDATE, DELETE = "INSERT", "UPDATE", "DELETE"
SHARED_CALLS: Dict[str, Tuple[str, ...]] = {
    "announce_create": (INSERT,),
    "announce_insert": (INSERT,),
    "start_workflows_of_create": (INSERT,),
    "finish_create": (INSERT,),
    "announce_update": (UPDATE,),
    "announce_upsert": (INSERT, UPDATE),
    "announce_delete": (DELETE,),
    "announce_bookkeeping": (UPDATE,),
    "start_workflows_watching": (UPDATE,),
    "make_update": (UPDATE,),
    "write_found": (UPDATE,),
    "read_after": (UPDATE,),
}
# These tell of the update they are given to make.
MAKES_THE_WRITE = frozenset({"make_update", "write_found"})
# This one, of a `FoundOut`, tells of the updates before it. Others have functions of its name.
READS_IT_AFTERWARDS = "read_after"
FOUND_OUT = "FoundOut::"
# Their table stands in an `OwnUpdate` or a `FoundRow`.
MADE_TABLE_RE = re.compile(r'\btable_name:\s*"([A-Za-z]+)"')

TOKEN_RE = re.compile(
    r'\b[bc]?r(?P<h>#*)".*?"(?P=h)'
    r"|//[^\n]*"
    r"|/\*.*?\*/"
    r'|(?:\b[bc])?"(?:[^"\\]|\\.)*"'
    r"|'(?:\\u\{[0-9a-fA-F_]+\}|\\x[0-9a-fA-F]{2}|\\.|[^\\'\n])'",
    re.S,
)
STATEMENT_RE = re.compile(
    r"\b(INSERT\s+INTO|UPDATE|DELETE\s+FROM)\s+(?:ONLY\s+)?(?:public\.)?"
    r'(?:\\?"([A-Za-z]+)\\?"|\\?"?(\{[^{}]*\})\\?"?)'
)
SOFT_DELETE_RE = re.compile(r'\bSET\b[^;]*?\\?"deletedAt\\?"\s*=(?!\s*NULL)', re.S)
# A function, or a route made with `route!(name, ..., |call| { ... })`.
FN_RE = re.compile(r"\b(?:fn\s+|route!\(\s*)([A-Za-z_][A-Za-z0-9_]*)")
CONST_RE = re.compile(r"\b(?:const|static)\s+([A-Z_][A-Z0-9_]*)\s*:[^=;]*=\s*$")
CFG_RE = re.compile(r"#\[cfg\(([^\]]*)\)\]")
UNLESS_RE = re.compile(r"\bnot\s*\((?:[^()]|\([^()]*\))*\)")
FOR_TESTS_RE = re.compile(r'\btest\b|"testing"|"testkit"')
MODULE_RE = re.compile(r"\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+([a-z_0-9]+)\s*;")
PATH_RE = re.compile(r'#\[path\s*=\s*"([^"]+)"\]')
CALL_RE = re.compile(r"\b([a-z_][a-z0-9_]*)\s*(?:::<[^()]*>)?\(")
TOLD_BY_RE = re.compile(r"^told by ([A-Za-z_][A-Za-z0-9_]*)$")


class Write(NamedTuple):
    """One statement: where it is, what it writes, and where in the file it is used."""

    path: str
    function: str
    op: str
    table: str
    line: int
    at: int


class Entry(NamedTuple):
    """One entry of the list."""

    path: str
    function: str
    op: str
    table: str
    reason: str
    line: int


class Told(NamedTuple):
    """One shared call: what it tells of, of which table (none when it is not a literal), where."""

    ops: Tuple[str, ...]
    table: Optional[str]
    at: int


class Source:
    """A Rust file read for the check: its text, its code alone, and its functions."""

    def __init__(self, path: str, text: str) -> None:
        self.path = path
        self.text = text
        self.strings: List[Tuple[int, int]] = []

        def blank(match: "re.Match[str]") -> str:
            token = match.group(0)
            if not token.startswith(("/", "'")):
                self.strings.append(match.span())
            return re.sub(r"[^\n]", " ", token)

        self.code = TOKEN_RE.sub(blank, text)
        self.blocks = self._pair_braces()
        self.tests = self._test_ranges()
        self.functions = self._functions()

    def _pair_braces(self) -> Dict[int, int]:
        pairs: Dict[int, int] = {}
        stack: List[int] = []
        for match in re.finditer(r"[{}]", self.code):
            if match.group(0) == "{":
                stack.append(match.start())
            elif stack:
                pairs[stack.pop()] = match.start()
        return pairs

    def _body_from(self, start: int) -> Optional[Tuple[int, int]]:
        """The braces of the item that begins at `start`, none when it ends before any."""
        depth = 0
        for match in re.finditer(r"[()\[\]{};]", self.code[start:]):
            char, at = match.group(0), start + match.start()
            if char in "([":
                depth += 1
            elif char in ")]":
                depth -= 1
            elif depth == 0:
                end = self.blocks.get(at) if char == "{" else None
                return (at, end) if end is not None else None
        return None

    def _for_tests(self) -> Iterable[int]:
        """Where the attributes end that keep what follows them for tests alone."""
        for match in CFG_RE.finditer(self.code):
            condition = UNLESS_RE.sub("", self.text[match.start(1) : match.end(1)])
            if FOR_TESTS_RE.search(condition):
                yield match.end()

    def _test_ranges(self) -> List[Tuple[int, int]]:
        bodies = [self._body_from(end) for end in self._for_tests()]
        return [body for body in bodies if body is not None]

    def test_modules(self, file: pathlib.Path) -> Iterable[pathlib.Path]:
        """The files, and directories, of the modules this one declares for tests alone."""
        inside = file.parent if file.name in ("lib.rs", "main.rs", "mod.rs") else file.with_suffix("")
        for end in self._for_tests():
            module = MODULE_RE.match(self.code, end)
            if module:
                named = PATH_RE.search(self.text, end, module.end())
                if named:
                    yield pathlib.Path(os.path.normpath(file.parent / named.group(1)))
                else:
                    yield inside / (module.group(1) + ".rs")
                    yield inside / module.group(1)

    def _functions(self) -> List[Tuple[int, int, str]]:
        found = []
        for match in FN_RE.finditer(self.code):
            body = self._body_from(match.end())
            if body is not None:
                found.append((match.start(), body[1], match.group(1)))
        return found

    def is_test(self, at: int) -> bool:
        return any(start <= at <= end for start, end in self.tests)

    def function_at(self, at: int) -> Optional[Tuple[int, int, str]]:
        around = [f for f in self.functions if f[0] <= at <= f[1]]
        return min(around, key=lambda f: f[1] - f[0]) if around else None

    def line_of(self, at: int) -> int:
        return self.text.count("\n", 0, at) + 1

    def _call_end(self, opened: int) -> int:
        """Where the call ends whose arguments begin at the parenthesis `opened`."""
        depth = 0
        for match in re.finditer(r"[()]", self.code[opened:]):
            depth += 1 if match.group(0) == "(" else -1
            if depth == 0:
                return opened + match.start()
        return opened

    def shared_calls(self, start: int, end: int, write_at: int = 0) -> List[Told]:
        """The shared calls between `start` and `end` that can be for a write at `write_at`: those
        made after it, and one that makes it."""
        calls = []
        for match in CALL_RE.finditer(self.code, start, end):
            name = match.group(1)
            ops = SHARED_CALLS.get(name)
            is_read = name == READS_IT_AFTERWARDS
            if not ops or (is_read and FOUND_OUT not in self.code[start:end]):
                continue
            if is_read or name in MAKES_THE_WRITE:
                at = match.start() if is_read else self._call_end(match.end() - 1)
                named = set(MADE_TABLE_RE.findall(self.text, start, end))
                table = named.pop() if len(named) == 1 else None
            else:
                at = match.start()
                first = re.match(r'\s*"([A-Za-z]+)"\s*,', self.text[match.end():match.end() + 200])
                table = first.group(1) if first else None
            if at >= write_at:
                calls.append(Told(ops, table, at))
        return calls


class Crate:
    """The production files of one crate, and what each function of it tells of."""

    def __init__(self, sources: Dict[str, Source]) -> None:
        self.sources = sources
        self.tellers: Dict[str, List[Told]] = {}
        for source in sources.values():
            for start, end, name in source.functions:
                calls = source.shared_calls(start, end)
                if calls and not source.is_test(start):
                    self.tellers.setdefault(name, []).extend(calls)

    def told_by(self, name: str) -> List[Told]:
        """What a function tells of itself, or by a function of the crate it calls."""
        told = list(self.tellers.get(name, ()))
        for source in self.sources.values():
            for start, end, function in source.functions:
                if function == name:
                    for match in CALL_RE.finditer(source.code, start, end):
                        if match.group(1) != name:
                            told.extend(self.tellers.get(match.group(1), ()))
        return told

    def is_told(self, source: Source, write: Write) -> bool:
        """Whether the function a write is in goes on to tell of it."""
        around = source.function_at(write.at)
        if around is None:
            return False
        start, end, name = around
        if any(tells(call, write) for call in source.shared_calls(start, end, write.at)):
            return True
        for match in CALL_RE.finditer(source.code, write.at, end):
            called = match.group(1)
            if called != name and any(tells(call, write) for call in self.tellers.get(called, ())):
                return True
        return False


def tells(call: Told, write: Write) -> bool:
    """Whether a shared call is the one for a write. A table not named by both may be the same."""
    is_named = call.table is not None and not write.table.startswith("{")
    return write.op in call.ops and (not is_named or call.table == write.table)


def workflow_tables(root: pathlib.Path) -> Dict[str, Set[str]]:
    """The tables workflows can wait for, each with the writes that start them."""
    schema_path = root / SCHEMA_PATH
    if schema_path.is_dir():
        pg_dir = schema_path / "postgres"
        models = [
            json.loads(model_file.read_text(encoding="utf-8"))
            for model_file in sorted(pg_dir.glob("*.json"))
        ]
    else:
        with gzip.open(schema_path, "rt", encoding="utf-8") as file:
            models = json.load(file)["postgresModels"]
    tables: Dict[str, Set[str]] = {}
    for model in models:
        enabled = model.get("enableWorkflow") or {}
        ops = {
            op
            for op, key in ((INSERT, "create"), (UPDATE, "update"), (DELETE, "delete"))
            if enabled.get(key)
        }
        if ops:
            tables[model["tableName"]] = ops
    return tables


def read_crates(root: pathlib.Path) -> Iterable[Dict[str, Source]]:
    """The production files of each crate."""
    for base in SOURCE_ROOTS:
        if not (root / base).is_dir():
            continue
        for manifest in sorted((root / base).glob("*/Cargo.toml")):
            directory = manifest.parent
            sources: Dict[pathlib.Path, Source] = {}
            for file in sorted((directory / "src").rglob("*.rs")):
                path = file.relative_to(root).as_posix()
                if path.startswith(SKIPPED_PATHS) or SKIPPED_DIRS & set(file.parts):
                    continue
                sources[file] = Source(path, file.read_text(encoding="utf-8"))
            for_tests: Set[pathlib.Path] = set()
            for file, source in sources.items():
                for_tests.update(source.test_modules(file))
            yield {
                source.path: source
                for file, source in sources.items()
                if file not in for_tests and not for_tests & set(file.parents)
            }


def writes_of(crate: Crate, tables: Dict[str, Set[str]]) -> Iterable[Tuple[Source, Write]]:
    """The statements of a crate's production code on the tables workflows can wait for."""
    for source in crate.sources.values():
        for start, end in source.strings:
            if source.is_test(start):
                continue
            for match in STATEMENT_RE.finditer(source.text, start, end):
                op = match.group(1).split()[0].upper()
                if op == UPDATE and SOFT_DELETE_RE.search(source.text, match.end(), end):
                    op = DELETE
                table = match.group(2) or match.group(3)
                if not table.startswith("{") and op not in tables.get(table, ()):
                    continue
                at = match.start()
                around = source.function_at(at)
                if around is not None:
                    yield source, Write(source.path, around[2], op, table, source.line_of(at), at)
                    continue
                constant = CONST_RE.search(source.code[:start].rstrip() + " ")
                name = constant.group(1) if constant else "(file)"
                used = list(uses_of(crate, name)) if constant else []
                for user, use, function in used:
                    yield user, Write(user.path, function, op, table, user.line_of(use), use)
                if not used:
                    yield source, Write(source.path, name, op, table, source.line_of(at), at)


def uses_of(crate: Crate, constant: str) -> Iterable[Tuple[Source, int, str]]:
    """Where the functions of a crate use a constant."""
    named = re.compile(r"\b" + constant + r"\b")
    for source in crate.sources.values():
        if constant in source.code:
            for match in named.finditer(source.code):
                around = source.function_at(match.start())
                if around is not None and not source.is_test(match.start()):
                    yield source, match.start(), around[2]


def read_list(text: str) -> Tuple[List[Entry], List[str]]:
    """The entries of the list, and what is wrong with its lines."""
    entries, errors = [], []
    path = ""
    for number, line in enumerate(text.splitlines(), start=1):
        if not line.strip() or line.startswith("#"):
            continue
        if not line.startswith(" "):
            path = line.strip()
            continue
        match = re.match(
            r"^  ([A-Za-z_][A-Za-z0-9_]*|\(file\)): (INSERT|UPDATE|DELETE) (.+?) - (\S.*)$", line
        )
        if not match or not path:
            errors.append(f"{LIST_PATH}:{number}: cannot be read: {line.strip()}")
            continue
        function, op, tables, reason = match.groups()
        for table in tables.split(", "):
            entries.append(Entry(path, function, op, table, reason.strip(), number))
    return entries, errors


class Found(NamedTuple):
    """What the check finds."""

    unlisted: List[Write]  # Nobody is told of them, and they are not on the list.
    errors: List[str]  # What is wrong with the list.
    left_over: List[str]  # Its entries that match nothing any more.
    total: int  # How many plain writes there are.


def check(root: pathlib.Path) -> Found:
    tables = workflow_tables(root)
    entries, errors = read_list((root / LIST_PATH).read_text(encoding="utf-8"))
    listed: Dict[Tuple[str, str, str, str], List[Entry]] = {}
    for entry in reversed(entries):
        listed.setdefault((entry.path, entry.function, entry.op, entry.table), []).append(entry)
    unlisted, total = [], 0
    for sources in read_crates(root):
        crate = Crate(sources)
        for source, write in writes_of(crate, tables):
            total += 1
            if crate.is_told(source, write):
                continue
            waiting = listed.get((write.path, write.function, write.op, write.table))
            if not waiting:
                unlisted.append(write)
                continue
            entry = waiting.pop()
            told_by = TOLD_BY_RE.match(entry.reason)
            if told_by:
                if not any(tells(call, write) for call in crate.told_by(told_by.group(1))):
                    errors.append(
                        f"{LIST_PATH}:{entry.line}: {told_by.group(1)} tells nobody of the "
                        f"{write.op} of {write.table} in {write.function}"
                    )
    left_over = [
        f"{LIST_PATH}:{entry.line}: {entry.function} in {entry.path} has no {entry.op} of "
        f"{entry.table} left that tells nobody: the entry can go"
        for waiting in listed.values()
        for entry in waiting
    ]
    return Found(unlisted, sorted(set(errors)), sorted(set(left_over)), total)


def as_entries(writes: Sequence[Write]) -> str:
    """Writes as entries of the list."""
    lines: List[str] = []
    for path in sorted({write.path for write in writes}):
        lines.append(path)
        for write in sorted((w for w in writes if w.path == path), key=lambda w: w.at):
            lines.append(f"  {write.function}: {write.op} {write.table} - ")
    return "\n".join(lines)


def run_check(root: pathlib.Path) -> int:
    found = check(root)
    for write in found.unlisted:
        print(
            f"FAIL {write.path}:{write.line}: {write.function} writes {write.table} with SQL of "
            f"its own ({write.op}), and the workflows that wait for it do not start.",
            file=sys.stderr,
        )
    if found.unlisted:
        print(
            "\nAfter the write is committed, call announce_insert, announce_update, "
            "announce_upsert, announce_delete\nor announce_bookkeeping (rust/crates/ou-db-pg/src/"
            "service/direct_writes.rs). Where the row may hold already\nwhat is written, make it by "
            "write_found (found_out.rs beside it). When no workflow should hear of it, add it\nto "
            f"{LIST_PATH} with the reason:\n--unlisted prints the entries to "
            "complete.",
            file=sys.stderr,
        )
    for error in found.errors:
        print(f"FAIL {error}", file=sys.stderr)
    if found.unlisted or found.errors:
        return 1
    # Only beside a check that passed: a failure would drown among them.
    for line in found.left_over:
        print(f"note {line}")
    print(f"ok  Each of the {found.total} plain writes on tables with workflows is told of or listed.")
    return 0


def run_self_test() -> int:
    tables = {"Service": {INSERT, UPDATE, DELETE}, "Label": {INSERT}}

    def silent(*texts: str) -> List[Tuple[str, str, str]]:
        sources = {f"f{i}.rs": Source(f"f{i}.rs", text) for i, text in enumerate(texts)}
        crate = Crate(sources)
        return [
            (write.function, write.op, write.table)
            for source, write in writes_of(crate, tables)
            if not crate.is_told(source, write)
        ]

    insert = 'sqlx::query(r#"INSERT INTO "Service" ("_id") VALUES ($1)"#).execute(pool).await?;'
    update = 'sqlx::query(r#"UPDATE "Service" SET "name" = $1"#).execute(pool).await?;'
    cases: Sequence[Tuple[str, List[str], List[Tuple[str, str, str]]]] = [
        ("a write nobody is told of", [f"fn a() {{ {insert} }}"], [("a", INSERT, "Service")]),
        (
            "a write told of after it",
            [f'fn a() {{ {insert} announce_insert("Service", &[id]).await; }}'],
            [],
        ),
        (
            "told of before the write, of another table, or of another kind of write",
            [
                f'fn a() {{ announce_insert("Service", &[id]).await; {insert} }}',
                f'fn b() {{ {insert} service.announce_insert("Label", &[id]).await; }}',
                f'fn c() {{ {update} service.announce_delete("Service", &[id], p).await; }}',
            ],
            [("a", INSERT, "Service"), ("b", INSERT, "Service"), ("c", UPDATE, "Service")],
        ),
        (
            "told by a function of the crate it calls",
            [
                f"fn a() {{ {update} tell(id).await; }}",
                'async fn tell(id: Uuid) { announce_update("Service", &[id], &["name"]).await; }',
            ],
            [],
        ),
        (
            "a soft delete is a delete",
            [
                'fn a() { q(r#"UPDATE "Service" SET "updatedAt" = now(), "deletedAt" = now()"#); }',
                'fn b() { q(r#"UPDATE "Service" SET "deletedAt" = NULL"#); }',
            ],
            [("a", DELETE, "Service"), ("b", UPDATE, "Service")],
        ),
        (
            "a table without workflows, or none for this kind of write",
            ['fn a() { q(r#"UPDATE "Label" SET "name" = $1"#); q(r#"DELETE FROM "User""#); }'],
            [],
        ),
        (
            "comments and tests are no writers",
            [
                f"// {insert}\nfn a() {{ /* {update} */ }}\n"
                f"#[cfg(test)]\nmod tests {{ fn b() {{ {insert} }} }}\n"
                f"#[cfg(any(test, feature = \"testkit\"))]\nfn c() {{ {insert} }}\n"
                f"#[cfg(not(any(test, feature = \"testkit\")))]\nfn d() {{ {insert} }}\n",
            ],
            [("d", INSERT, "Service")],
        ),
        (
            "a statement in a constant counts where it is used",
            [
                f'const MAKE: &str = r#"INSERT INTO "Service" ("_id") VALUES ($1)"#;\n'
                "fn a() { query(MAKE); }\n"
                'fn b() { query(MAKE); announce_insert("Service", &[id]); }',
                'const UNUSED: &str = "DELETE FROM \\"Service\\"";',
            ],
            [("a", INSERT, "Service"), ("UNUSED", DELETE, "Service")],
        ),
        (
            "an update that is made by the call that tells of it",
            [
                'fn a() { let change = OwnUpdate { table_name: "Service", id };'
                f" make_update(s, p, change, move |conn| Box::pin(async {{ {update} }})).await; }}",
                f"fn b() {{ make_update(s, p, change, write).await; {update} }}",
                'fn c() { let change = OwnUpdate { table_name: "Label", id };'
                f" make_update(s, p, change, move |conn| Box::pin(async {{ {update} }})).await; }}",
                'fn d() { let sql = format!(r#"UPDATE "{table}" SET "x" = 1"#);'
                " make_update(s, p, change, move |conn| run(conn, sql)).await; }",
            ],
            [("b", UPDATE, "Service"), ("c", UPDATE, "Service")],
        ),
        (
            "an update of what was found out, given to its call or built before it",
            [
                'fn a() { let row = FoundRow { table_name: "Service", id };'
                f" let statement = {update} write_found(pool, row, statement).await; }}",
                f"fn b() {{ write_found(pool, run_of(id), {update}).await; }}",
                'fn c() { let row = FoundRow { table_name: "Label", id };'
                f" let statement = {update} write_found(pool, row, statement).await; }}",
                f"fn d() {{ write_found(pool, run_of(id), statement).await; {update} {insert} }}",
            ],
            [("c", UPDATE, "Service"), ("d", UPDATE, "Service"), ("d", INSERT, "Service")],
        ),
        (
            "an update between the two reads of what was found out",
            [
                "fn a() { let mut found = FoundOut::about(run_of(id)).await;"
                f" found.read_before(&mut tx).await?; {update} found.read_after(&mut tx).await?; }}",
                f"fn b() {{ let found = FoundOut::about(row).await; found.read_after(c); {update} }}",
                f"fn c() {{ let row = read_before(id); {update} read_after(id); }}",
            ],
            [("b", UPDATE, "Service"), ("c", UPDATE, "Service")],
        ),
        (
            "a table that is filled in is told of by any table's call",
            [
                'fn a() { q(format!(r#"UPDATE "{table}" SET "x" = 1"#)); }',
                'fn b() { q(format!(r#"UPDATE "{table}" SET "x" = 1"#)); announce_update(t, i, c); }',
            ],
            [("a", UPDATE, "{table}")],
        ),
        (
            "a route is a function of its name",
            [f"route!(\n    /// Runs it.\n    run_now,\n    OPERATE,\n    |call| {{ {update} }}\n);"],
            [("run_now", UPDATE, "Service")],
        ),
        (
            "braces and quotes in strings and characters do not end a function",
            [f"fn a() {{ let open = '{{'; let quote = '\"'; let text = \"}}\"; {insert} }}"],
            [("a", INSERT, "Service")],
        ),
    ]
    for name, texts, expected in cases:
        found = silent(*texts)
        if found != expected:
            print(f"FAIL self-test {name!r}: expected {expected}, got {found}", file=sys.stderr)
            return 1
    entries, errors = read_list(
        "# a comment\n\nf.rs\n  a: INSERT Service, Label - Node writes them so\n  b: SELECT x - y\n"
    )
    read = [(e.path, e.function, e.op, e.table, e.reason) for e in entries]
    expected_entries = [
        ("f.rs", "a", INSERT, "Service", "Node writes them so"),
        ("f.rs", "a", INSERT, "Label", "Node writes them so"),
    ]
    if read != expected_entries or len(errors) != 1:
        print(f"FAIL self-test of the list: got {read}, {errors}", file=sys.stderr)
        return 1
    print(f"ok  {len(cases) + 1} self-tests passed.")
    return 0


def main(argv: Sequence[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--unlisted", action="store_true", help="Print unlisted writes as entries.")
    parser.add_argument("--self-test", action="store_true", help="Run this script's unit tests.")
    args = parser.parse_args(argv)
    root = pathlib.Path(__file__).resolve().parents[2]
    if args.self_test:
        failed = run_self_test()
        if failed:
            return failed
    if args.unlisted:
        print(as_entries(check(root).unlisted))
        return 0
    return run_check(root)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
