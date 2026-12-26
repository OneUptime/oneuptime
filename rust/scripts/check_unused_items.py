#!/usr/bin/env python3
"""Finds what is public in the Rust workspaces and used by no program.

The compiler tells of private code that nobody uses. Of a `pub` item it cannot: another crate may
use it. So functions, constants and types stay that only tests name, or nobody: the older twin of
what the server calls, a store in memory where the server has a database, a way in for a test.
They cost everybody who reads the code, and a test of them says nothing about the code that runs.

This check follows the names from the `main` of each program through the production code of both
workspaces. It fails on a public function, method, constant, static, struct, enum, trait or type
that it does not come to, unless the list beside it, unused_items.txt, says why that one stays. It
fails on an entry too that is not needed any more, so that the list only gets shorter.

Names are looked up as Rust does it, by modules and imports, so of several items with one name the
right one counts as used. The rest of the rules:

- What stands behind `#[cfg(test)]`, or behind a feature that only tests switch on (`FOR_TESTS`),
  is not production code. What is for another system, as `#[cfg(windows)]`, is.
- A name in a format string (`"{NAME:?}"`) or in an attribute (`default = "name"`) is a use. A
  `pub use` is none: it only hands the name on.
- What names an item has to be used itself: of two functions that only call each other, none is.
- `x.name()` does not say which type `x` is of. It uses the method `name` of every used type that
  the crate can know. Wherever this script cannot tell, the item counts as used.
- Of an unused type only the type itself is told, not its methods.

An entry of the list names the file, the item, and why it stays:

    rust/crates/ou-example/src/store.rs
      LIMIT - the example in the docs reads it
      Store::flush - leftover

`leftover` marks what was there when this check was made. It is to go, and no new one is added.

Modes:
  (none)        Runs the check.
  --unlisted    Prints what is unused and not listed, as entries to complete.
  --shorten     Takes the entries out of the list that are not needed any more.
  --self-test   Runs the unit tests of this script first.

It relies on the format that `cargo fmt` gives the code. Needs Python 3.8 or later and no
third-party packages.
"""

import argparse
import os
import pathlib
import re
import sys
import tempfile
from typing import (
    Any,
    Dict,
    FrozenSet,
    Iterator,
    List,
    NamedTuple,
    Optional,
    Sequence,
    Set,
    Tuple,
    Union,
)

from check_rust_hygiene import collect_crate_dependencies, load_toml

LIST_PATH = "rust/scripts/unused_items.txt"
WORKSPACES = ("rust", "ee/Rust")
CRATE_FOLDERS = ("rust/crates", "rust/bins", "ee/Rust")
# The features that only the tests of other crates switch on.
FOR_TESTS = frozenset({"testkit", "testing"})

# Comments, strings and characters. Each kind begins with a character of its own: that is what
# makes the pattern fast.
TOKEN_RE = re.compile(
    r"//[^\n]*(?:\n[ \t]*//[^\n]*)*"
    r'|r(?P<h>#*)".*?"(?P=h)'
    r"|/\*.*?\*/"
    r'|"[^"\\]*(?:\\.[^"\\]*)*"'
    r"|'(?:\\u\{[0-9a-fA-F_]+\}|\\x[0-9a-fA-F]{2}|\\.|[^\\'\n])'",
    re.S,
)
# The names that a format string takes from the code: `{name}`, `{name:?}`, `{:>width$}`.
IN_FORMAT_RE = re.compile(r"(?<!\{)(?:\{\{)*\{([A-Za-z_]\w*)\s*[:}]|([A-Za-z_]\w*)\$")
# What stands before the strings that this script reads itself (the first two), and before those
# that are paths.
KEY_RE = re.compile(
    r"(?:(#\[path|\bfeature)|\b(?:default|with|serialize_with|deserialize_with|skip_serializing_if"
    r"|getter|try_from|from|into|remote)) = $"
)
LONGEST_KEY = len(" skip_serializing_if = ")
PATH_IN_STRING_RE = re.compile(r"[A-Za-z_][\w:<>, ]*")
# The `..` of a range, which is no part of the name after it: not that of a file's `../`.
RANGE_RE = re.compile(r"\.\.(?!/)")
RAW_NAME_RE = re.compile(r"\br#(?=[a-z])")

CFG_RE = re.compile(r"#(!?)\[\s*cfg\s*\(")
TEST_RE = re.compile(r"#\[\s*(?:tokio::)?test\b")
CFG_PART_RE = re.compile(r'\b(not|any|all)\s*\(|(\w+)(?:\s*=\s*"([^"]*)")?|([),])')
ATTRIBUTE_RE = re.compile(r"\s*#!?\[(?:[^\[\]]|\[(?:[^\[\]]|\[[^\[\]]*\])*\])*\]")
MODULE_PATH_RE = re.compile(r'#\[path = "([^"]+)"')
HEAD_RE = re.compile(
    r"\s*(?P<pub>pub\s+)?(?:pub\([^)]*\)\s+)?"
    r"(?:(?:default|async|unsafe|const(?=\s+(?:async|unsafe|extern|fn)\b)"
    r'|extern(?=\s+"[^"]*"\s+fn\b)|"[^"]*"(?=\s+fn\b))\s+)*'
    r"(?P<kind>fn|struct|enum|union|trait|type|const|static|mod|impl|use|macro_rules!"
    r"|extern\s+crate)"
    r"(?=[\s<])\s*(?:mut\s+)?(?P<name>[A-Za-z_]\w*)?"
)
# These end at their semicolon, whatever braces come before it.
UNTIL_SEMICOLON = frozenset({"use", "const", "static", "type", "extern crate"})
TYPES = frozenset({"struct", "enum", "union", "trait", "type"})
BRACKET_RE = re.compile(r"[\[\](){};]")
BRACKET_OR_COMMA_RE = re.compile(r"[\[\](){};,]")
LET_RE = re.compile(r"\s*let\b")
BETWEEN_RE = re.compile(r"\s*;?\s*")
SPACES_RE = re.compile(r"\s+")
INNER_USE_RE = re.compile(r"^ +(?:pub(?:\([^)]*\))?\s+)?use\s+([^;]+);", re.M)
SELF_RE = re.compile(r"\(\s*(?:&\s*(?:'\w+\s+)?)?(?:mut\s+)?self\b")
TYPE_PATH_RE = re.compile(
    r"(?:&\s*(?:'\w+\s+)?(?:mut\s+)?|dyn\s+)*((?:[A-Za-z_]\w*::)*[A-Za-z_]\w*)"
)
FN_NAME_RE = re.compile(r"\bfn\s+(\w+)")

# The names in a piece of code: `path::to::name`, `.name(` where a method is called, `name:` for a
# field. After generics, as in `Type::<T>::name`, the rest of the path is read by itself.
NAMES_RE = re.compile(r"[.A-Za-z_][\w:]*\(?")
AFTER_GENERICS_RE = re.compile(r">::([A-Za-z_]\w*)")
PATH_BEFORE_RE = re.compile(r"((?:[A-Za-z_]\w*::)+)$")
# The types that Rust knows without an import. Any other unknown one is a parameter: `T::name`.
PRELUDE = frozenset(
    "Option Some None Result Ok Err Vec String Box Default From Into Iterator IntoIterator ToString"
    " ToOwned AsRef AsMut Clone Copy Send Sync Drop Fn FnMut FnOnce Eq Ord PartialEq PartialOrd"
    " Extend DoubleEndedIterator ExactSizeIterator TryFrom TryInto FromIterator".split()
)


class Crate:
    """A library or a program: what its modules declare, and the crates it is built from."""

    def __init__(self, name: str, file: pathlib.Path) -> None:
        self.name = name
        self.file = file
        self.is_program = False
        self.is_patch = False  # It takes the place of somebody else's crate, whose users call it.
        self.dependencies: Dict[str, "Crate"] = {}
        self.sees: Set["Crate"] = set()  # Itself, what it depends on, and what that depends on.
        self.items: List["Item"] = []  # Functions, constants and types, and the methods of types.
        self.impls: List["Item"] = []
        self.always_used: List["Item"] = []  # The macros and their calls: who uses them is unknown.
        self.root = Module(self, None, str(file), "")


class Module:
    """A module: what it declares, and what it imports under which name."""

    def __init__(self, crate: Crate, parent: Optional["Module"], file: str, code: str) -> None:
        self.crate = crate
        self.parent = parent
        self.file = file
        self.code = code
        self.own: Dict[str, List[Union["Module", "Item"]]] = {}
        self.imports: Dict[str, List[List[str]]] = {}
        self.handed_on: Set[str] = set()  # What it imports with `pub use`.
        self.globs: List[List[str]] = []


class Item:
    """Something that a module declares, and the piece of code in which it names others."""

    def __init__(
        self, module: Module, kind: str, name: str, start: int, end: int, is_pub: bool = False
    ) -> None:
        self.module = module
        self.kind = kind
        self.name = name
        self.start = start
        self.end = end
        self.is_pub = is_pub
        self.is_method = False
        self.is_used = False
        self.owner: Optional["Item"] = None  # The type that a method or an impl is of.
        self.trait_name = ""  # Of an impl, as it says it, and the trait itself when it is ours.
        self.trait: Optional["Item"] = None
        self.members: Dict[str, List["Item"]] = {}  # Of a type: its methods and constants.
        self.impls: List["Item"] = []  # Of a type or a trait: those that are used with it.

    @property
    def text(self) -> str:
        return self.module.code[self.start : self.end]

    @property
    def line(self) -> int:
        code = self.module.code
        at = _after_attributes(code, self.start, self.end)
        return code.count("\n", 0, at + len(code[at:]) - len(code[at:].lstrip())) + 1

    @property
    def full_name(self) -> str:
        return f"{self.owner.name}::{self.name}" if self.owner else self.name


class Outside:
    """What belongs to somebody else's crate."""


OUTSIDE = Outside()
Found = Tuple[Union[Module, Item, Outside], ...]


# Reading a file.


def _stand_in(token_match: "re.Match[str]") -> str:
    """What is left of a comment, a string or a character: the names it takes from the code."""
    token = token_match.group(0)
    if token[0] == "'":
        return "' '"
    lines = "\n" * token.count("\n")
    if token[0] == "/":
        return lines
    text, start, string = token_match.string, token_match.start(), token[1:-1]
    if text.startswith("= ", start - 2):
        key = KEY_RE.search(text, max(0, start - LONGEST_KEY), start)
        if key and key.group(1) and not BRACKET_RE.search(token):
            return token
        if key and PATH_IN_STRING_RE.fullmatch(string):
            if key.group(0).startswith("with"):  # It names a module with these two in it.
                string = f"{string}::serialize {string}::deserialize"
            return f'" {string} "'
    names = [a or b for a, b in IN_FORMAT_RE.findall(token)] if "{" in token else ()
    return f'" {" ".join(names)} "{lines}' if names else '""' + lines


def code_of(text: str) -> str:
    """The code of a file without its comments, and of its strings only the names they take from
    the code. Every line stays on its line."""
    code = RANGE_RE.sub(".. ", TOKEN_RE.sub(_stand_in, text))
    return RAW_NAME_RE.sub("", code) if "r#" in code else code


def _holds(parts: List[Tuple[str, str, str, str]]) -> Optional[bool]:
    """Whether a condition holds in production: None when it does in one build and not in another.
    Takes the parts it has read off the list."""
    group, name, value, _ = parts.pop(0)
    if not group:
        is_for_tests = name == "test" or (name == "feature" and value in FOR_TESTS)
        return False if is_for_tests else None
    held: List[Optional[bool]] = []
    while parts:
        if not parts[0][3]:
            held.append(_holds(parts))
        elif parts.pop(0)[3] == ")":
            break
    if group == "not":
        return None if held[0] is None else not held[0]
    decides = group == "any"
    if decides in held:
        return decides
    return None if None in held else not decides


def is_for_tests(condition: str) -> bool:
    """Whether what stands behind `#[cfg(condition)]` is in no production build."""
    parts = CFG_PART_RE.findall(condition)
    return bool(parts) and _holds(parts) is False


def without_tests(code: str) -> str:
    """The code that some production build has. Every line stays on its line."""
    kept: List[str] = []
    done = 0
    attributes = [*CFG_RE.finditer(code), *TEST_RE.finditer(code)]
    for found in sorted(attributes, key=lambda match: match.start()):
        start = found.start()
        attribute = ATTRIBUTE_RE.match(code, start)
        if start < done or not attribute:
            continue
        if found.re is CFG_RE:
            if not is_for_tests(code[found.end() : attribute.end() - 2]):
                continue
            if found.group(1):  # `#![cfg(test)]` is of the whole file.
                return ""
        end = _end_of_thing(code, attribute.end())
        kept.append(code[done:start])
        kept.append("\n" * code.count("\n", start, end))
        done = end
    kept.append(code[done:])
    return "".join(kept)


def _after_attributes(code: str, at: int, end: int) -> int:
    attribute = ATTRIBUTE_RE.match(code, at, end)
    while attribute:
        at = attribute.end()
        attribute = ATTRIBUTE_RE.match(code, at, end)
    return at


def _end_of_thing(code: str, at: int) -> int:
    """Where the item, the statement, the field or the arm ends whose attribute is before `at`."""
    at = _after_attributes(code, at, len(code))
    head = HEAD_RE.match(code, at)
    if head:
        return end_of(code, at, len(code), head.group("kind"))
    is_let = bool(LET_RE.match(code, at))
    depth = 0
    for bracket in BRACKET_OR_COMMA_RE.finditer(code, at):
        char = bracket.group(0)
        if char in "([{":
            depth += 1
        elif char in ")]}":
            depth -= 1
            if depth < 0:
                return bracket.start()
            if depth == 0 and char == "}" and not is_let:
                return bracket.end() + (code[bracket.end() : bracket.end() + 1] in (",", ";"))
        elif depth == 0 and not (is_let and char == ","):
            return bracket.end()
    return len(code)


def end_of(code: str, at: int, end: int, kind: str) -> int:
    """Where the item ends that begins at `at`, at the latest at `end`."""
    depth = 0
    for bracket in BRACKET_RE.finditer(code, at, end):
        char = bracket.group(0)
        if char == ";" and depth == 0:
            return bracket.end()
        if char == "{" and depth == 0 and kind not in UNTIL_SEMICOLON:
            return _end_of_block(code, bracket.start(), end)
        if char in "([{":
            depth += 1
        elif char in ")]}":
            depth -= 1
    return end


def _end_of_block(code: str, opened: int, end: int) -> int:
    """Where the block ends whose `{` is at `opened`: on its line, or on the first one that begins
    with a `}` right under the beginning of its line."""
    line_end = code.find("\n", opened, end)
    line_end = end if line_end < 0 else line_end
    if line_end > opened + 1:
        depth = 0
        for at in range(opened, line_end):
            depth += {"{": 1, "}": -1}.get(code[at], 0)
            if depth == 0:
                return at + 1
    line = code.rfind("\n", 0, opened) + 1
    indent = line
    while code[indent] == " ":
        indent += 1
    closing = "\n" + code[line:indent] + "}"
    closed = code.find(closing, line_end, end)
    return end if closed < 0 else closed + len(closing)


class Declared(NamedTuple):
    """What a piece of code declares, and where."""

    kind: str  # The word that Rust has for it, and "call" for the call of a macro.
    name: str
    is_pub: bool
    start: int  # Of its attributes.
    word: int  # Of the word for its kind.
    end: int


def declared(code: str, start: int, end: int) -> Iterator[Declared]:
    """What the code between `start` and `end` declares."""
    at = start
    while True:
        between = BETWEEN_RE.match(code, at, end)
        at = between.end() if between else at
        if at >= end:
            return
        after = _after_attributes(code, at, end)
        head = HEAD_RE.match(code, after, end)
        if head:
            kind, stop = head.group("kind"), end_of(code, after, end, head.group("kind"))
            is_pub = bool(head.group("pub"))
            yield Declared(kind, head.group("name") or "", is_pub, at, head.start("kind"), stop)
        else:
            stop = end_of(code, after, end, "call")
            yield Declared("call", "", False, at, after, stop)
        at = stop


# Reading the crates.


def read_use(tree: str, before: List[str], module: Module, is_pub: bool) -> None:
    """Notes what `use tree;` imports. `before` is the path that the tree hangs on."""
    tree = tree.strip()
    if tree.endswith("}"):
        head, _, inner = tree.partition("{")
        path = before + [part for part in head.replace(" ", "").split("::") if part]
        depth, last = 0, 0
        inner = inner[:-1] + ","
        for at, char in enumerate(inner):
            depth += {"{": 1, "}": -1}.get(char, 0)
            if char == "," and depth == 0:
                if inner[last:at].strip():
                    read_use(inner[last:at], path, module, is_pub)
                last = at + 1
        return
    said, _, alias = tree.partition(" as ")
    path = before + [part.strip() for part in said.split("::") if part.strip()]
    if path[-1] == "*":
        module.globs.append(path[:-1])
        return
    if path[-1] == "self":
        path.pop()
    name = alias.strip() or path[-1]
    module.imports.setdefault(name, []).append(path)
    if is_pub:
        module.handed_on.add(name)


def split_impl(header: str) -> Tuple[str, str]:
    """The trait, "" for none, and the type of `impl<T> Trait for Type<T> where ..`."""
    depth, at, last = 0, len("impl"), len(header)
    if header[at : at + 1] == "<":  # The parameters of the impl.
        while at == len("impl") or depth:
            depth += _angle(header, at)
            at += 1
    trait_end = 0
    for i in range(at, len(header)):
        depth += _angle(header, i) + {"(": 1, "[": 1, ")": -1, "]": -1}.get(header[i], 0)
        if depth == 0 and header[i] == " ":
            if header.startswith(" for ", i) and not trait_end:
                trait_end = i
            elif header.startswith(" where ", i):
                last = i
                break
    if not trait_end:
        return "", header[at:last].strip()
    return header[at:trait_end].strip().lstrip("!"), header[trait_end + 5 : last].strip()


def _angle(text: str, at: int) -> int:
    """1 for the `<` that opens generics, -1 for the `>` that closes them, 0 for `->` and `=>`."""
    if text[at] == ">":
        return 0 if text[at - 1] in "-=" else -1
    return 1 if text[at] == "<" else 0


def path_of(said: str) -> List[str]:
    """The path of a type, without references and generics: none for a tuple or a slice."""
    found = TYPE_PATH_RE.match(said)
    return found.group(1).split("::") if found else []


class Reader:
    """Reads the modules of crates from their files."""

    def __init__(self) -> None:
        self.codes: Dict[str, str] = {}

    def _code(self, file: str) -> str:
        """The production code of a file: none when there is no such file."""
        if file not in self.codes:
            path = pathlib.Path(file)
            text = path.read_text(encoding="utf-8", errors="replace") if path.is_file() else ""
            self.codes[file] = without_tests(code_of(text))
        return self.codes[file]

    def read(self, crate: Crate) -> None:
        file = str(crate.file)
        crate.root.code = self._code(file)
        self._declare(crate.root, os.path.dirname(file), 0, len(crate.root.code))
        script = crate.file.parent.parent / "build.rs"
        if script.is_file() and not crate.is_program:
            # It writes code of the crate: every name in it counts, those in its strings too.
            module = Module(crate, crate.root, str(script), script.read_text(encoding="utf-8"))
            module.globs.append(["super"])
            crate.always_used.append(Item(module, "call", "", 0, len(module.code)))

    def _declare(self, module: Module, folder: str, start: int, end: int) -> None:
        """Notes what the module declares between `start` and `end` of its code. The files of its
        own modules are in `folder`."""
        code, crate = module.code, module.crate
        inner: List[Declared] = []
        for found in declared(code, start, end):
            item = Item(module, found.kind, found.name, found.start, found.end, found.is_pub)
            if found.kind == "use":
                tree = SPACES_RE.sub(" ", code[found.word + len("use") : found.end - 1])
                read_use(tree, [], module, found.is_pub)
            elif found.kind == "mod":
                self._declare_module(module, found, folder)
                inner.append(found)
            elif found.kind == "impl":
                self._declare_impl(item, found)
            elif found.kind in ("call", "macro_rules!"):
                crate.always_used.append(item)
            elif found.name:
                crate.items.append(item)
                module.own.setdefault(found.name, []).append(item)
        # An import inside a function counts for its whole module.
        for use in INNER_USE_RE.finditer(code, start, end):
            if not any(part.start <= use.start() < part.end for part in inner):
                read_use(SPACES_RE.sub(" ", use.group(1)), [], module, False)

    def _declare_module(self, outer: Module, found: Declared, folder: str) -> None:
        code, inside = outer.code, os.path.join(folder, found.name)
        if code[found.end - 1] == "}":
            module = Module(outer.crate, outer, outer.file, code)
            self._declare(module, inside, code.index("{", found.word) + 1, found.end - 1)
        else:
            path = MODULE_PATH_RE.search(code, found.start, found.end)
            if path:
                file = os.path.normpath(os.path.join(os.path.dirname(outer.file), path.group(1)))
                inside = os.path.dirname(file)
            else:
                file = inside + ".rs"
                if not os.path.exists(file):
                    file = os.path.join(inside, "mod.rs")
            module = Module(outer.crate, outer, file, self._code(file))
            self._declare(module, inside, 0, len(module.code))
        outer.own.setdefault(found.name, []).append(module)

    def _declare_impl(self, item: Item, found: Declared) -> None:
        code = item.module.code
        brackets = BRACKET_RE.finditer(code, found.word, found.end)
        opened = next((at.start() for at in brackets if at.group(0) == "{"), found.end)
        header = SPACES_RE.sub(" ", code[found.word : opened]).strip()
        item.trait_name, item.name = split_impl(header)
        item.module.crate.impls.append(item)
        if item.trait_name:
            return
        item.end = opened
        for part in declared(code, opened + 1, found.end - 1):
            member = Item(item.module, part.kind, part.name, part.start, part.end, part.is_pub)
            opening = code.find("(", part.word, part.end)
            member.is_method = part.kind == "fn" and bool(SELF_RE.match(code, opening))
            item.members.setdefault(part.name, []).append(member)


class Package(NamedTuple):
    """A Cargo.toml and what is built from it."""

    name: str
    cargo: Dict[str, Any]
    library: Optional[Crate]
    programs: List[Crate]


def read_package(manifest: pathlib.Path) -> Package:
    cargo: Dict[str, Any] = load_toml(manifest)
    name = str(cargo["package"]["name"])
    source = manifest.parent / "src"
    mains = {manifest.parent / part["path"] for part in cargo.get("bin", ()) if "path" in part}
    mains.update([source / "main.rs", *source.glob("bin/*.rs"), *source.glob("bin/*/main.rs")])
    crate_name = name.replace("-", "_")
    programs = [Crate(crate_name, main) for main in sorted(mains) if main.is_file()]
    for program in programs:
        program.is_program = True
    library = Crate(crate_name, source / "lib.rs") if (source / "lib.rs").is_file() else None
    return Package(name, cargo, library, programs)


def read_crates(root: pathlib.Path) -> List[Crate]:
    """The crates that programs are built from, with everything they declare."""
    workspaces: List[Dict[str, Any]] = [load_toml(root / w / "Cargo.toml") for w in WORKSPACES]
    shared: Dict[str, Any] = {}
    patches: Set[str] = set()
    for cargo in workspaces:
        shared.update(cargo["workspace"].get("dependencies", {}))
        patches.update(cargo.get("patch", {}).get("crates-io", {}))
    manifests = [path for f in CRATE_FOLDERS for path in sorted((root / f).glob("*/Cargo.toml"))]
    packages = [read_package(manifest) for manifest in manifests]
    libraries = {package.name: package.library for package in packages if package.library}
    for package in packages:
        crates = [*package.programs, *([package.library] if package.library else [])]
        for name, spec in _dependencies(package.cargo):
            spec = spec if isinstance(spec, dict) else {}
            if spec.get("workspace"):
                spec = shared[name] if isinstance(shared.get(name), dict) else {}
            dependency = libraries.get(str(spec.get("package", name)))
            for crate in crates if dependency else ():
                crate.dependencies[name.replace("-", "_")] = dependency
        for program in package.programs if package.library else ():
            program.dependencies[program.name] = package.library
        if package.library:
            package.library.is_patch = package.name in patches

    # Somebody else's crate calls a patched one, so what that needs is built as well.
    starts = [program for package in packages for program in package.programs]
    starts.extend(library for library in libraries.values() if library.is_patch)
    built = list(dict.fromkeys(crate for start in starts for crate in _needs(start)))
    reader = Reader()
    for crate in built:
        crate.sees = set(_needs(crate))
        reader.read(crate)
    return built


def _needs(crate: Crate) -> List[Crate]:
    """A crate, what it depends on, and what that depends on."""
    needs, todo = [crate], [crate]
    while todo:
        for dependency in todo.pop().dependencies.values():
            if dependency not in needs:
                needs.append(dependency)
                todo.append(dependency)
    return needs


def _dependencies(cargo: Dict[str, Any]) -> Iterator[Tuple[str, Any]]:
    """The dependencies that production code can name. One that only a feature for tests switches
    on is left out."""
    normal, _, build, _ = collect_crate_dependencies(cargo)
    switched_on = {
        part.replace("dep:", "").split("/")[0].rstrip("?")
        for feature, parts in cargo.get("features", {}).items()
        if feature not in FOR_TESTS
        for part in parts
    }
    for name, (_, spec) in [*normal.items(), *build.items()]:
        if not isinstance(spec, dict) or not spec.get("optional") or name in switched_on:
            yield name, spec


# Following the names.


def _roles(found: Union[Module, Item, Outside]) -> FrozenSet[str]:
    """What a name that means this can not also mean: another "value", or another "type"."""
    if isinstance(found, Outside):
        return frozenset({"type", "value"})
    is_value = isinstance(found, Item) and found.kind in ("fn", "const", "static")
    return frozenset({"value" if is_value else "type"})


class Names:
    """What the names in the crates mean, and which items the programs use."""

    def __init__(self, crates: Sequence[Crate]) -> None:
        self.crates = crates
        self.todo: List[Item] = []
        self.meant: Dict[Module, Dict[str, Found]] = {}  # What the names of a module mean.
        self.busy: Set[Tuple[Module, str]] = set()
        self.said: Dict[Module, Dict[str, Found]] = {}  # What the names in its code use.
        # Of a module in use: the traits whose functions it can call, by the names of those.
        self.traits: Dict[Module, Dict[str, List[Item]]] = {}
        self.methods: Dict[str, List[Item]] = {}
        self.members: Dict[str, List[Item]] = {}
        # The crates that call a method of this name, and those that name a member of this name of
        # a type that this script does not know.
        self.calls: Dict[str, Set[Crate]] = {}
        self.guesses: Dict[str, Set[Crate]] = {}
        impls = [impl for crate in crates for impl in crate.impls]
        for impl in impls:
            path = path_of(impl.name)
            if not impl.trait_name and path and not self.resolve(impl.module, path):
                # A macro makes this type. Who uses it is not known.
                made = Item(impl.module, "enum", path[-1], 0, 0)
                impl.module.own.setdefault(made.name, []).append(made)
                impl.module.crate.always_used.append(made)
        self.meant.clear()
        for impl in impls:
            self._place(impl)

    def _place(self, impl: Item) -> None:
        """Gives an impl to its type and its trait, and the methods in it to the type."""
        for found in self.resolve(impl.module, path_of(impl.name)):
            for real in self.behind(found) if isinstance(found, Item) else ():
                impl.owner = real if isinstance(real, Item) and real.kind in TYPES else impl.owner
        for found in self.resolve(impl.module, path_of(impl.trait_name)):
            impl.trait = found if isinstance(found, Item) and found.kind == "trait" else impl.trait
        for side in (impl.owner, impl.trait):
            if side:
                side.impls.append(impl)
        if not impl.owner and not impl.trait:
            impl.module.crate.always_used.append(impl)
        for name, members in impl.members.items():
            for member in members:
                member.owner = impl.owner
                impl.module.crate.items.append(member)
                self.members.setdefault(name, []).append(member)
                if member.is_method:
                    self.methods.setdefault(name, []).append(member)
            if impl.owner:
                impl.owner.members.setdefault(name, []).extend(members)

    def lookup(self, module: Module, name: str) -> Found:
        """What a name means in a module: something of its own or an import, or else something that
        a glob brings. A function or constant may go by the name of a module or type: then it means
        both."""
        meant = self.meant.setdefault(module, {})
        if name in meant:
            return meant[name]
        if (module, name) in self.busy:  # `use list::list;` asks for the module of that name.
            return tuple(module.own.get(name, ()))
        self.busy.add((module, name))
        found: List[Union[Module, Item, Outside]] = []
        seen, todo = {module}, [(module, frozenset())]
        while todo:
            at, taken = todo.pop(0)
            here = list(at.own.get(name, ()))
            for path in at.imports.get(name, ()):
                here.extend(self.resolve(at, path, is_import=True))
            found.extend(one for one in here if not taken & _roles(one))
            taken = taken.union(*(_roles(one) for one in here))
            for target in self._glob_modules(at) if len(taken) < 2 else ():
                if target not in seen:
                    seen.add(target)
                    todo.append((target, taken))
        self.busy.discard((module, name))
        meant[name] = tuple(dict.fromkeys(found))
        return meant[name]

    def _glob_modules(self, module: Module) -> List[Module]:
        return [
            target
            for path in module.globs
            for target in self.resolve(module, path, is_import=True)
            if isinstance(target, Module)
        ]

    def _begin(self, module: Module, name: str, is_import: bool) -> Found:
        """What the first name of a path means."""
        if name == "crate":
            return (module.crate.root,)
        if name == "self":
            return (module,)
        if name == "super":
            return (module.parent,) if module.parent else ()
        found = self.lookup(module, name)
        if found:
            return found
        crate = module.crate.dependencies.get(name)
        if crate or name == module.crate.name:
            return ((crate or module.crate).root,)
        return (OUTSIDE,) if is_import else ()

    def resolve(
        self,
        module: Module,
        path: Sequence[str],
        is_import: bool = False,
        owner: Optional[Item] = None,
    ) -> Found:
        """What a path in a module means, and the types that it goes through. `owner` is the type
        that `Self` stands for."""
        if not path:
            return ()
        is_owner = owner is not None and path[0] == "Self"
        now: Found = (owner,) if owner and is_owner else self._begin(module, path[0], is_import)
        through: List[Item] = []
        for name in path[1:]:
            then: List[Union[Module, Item, Outside]] = []
            for found in now:
                if isinstance(found, Outside):
                    then.append(found)
                elif isinstance(found, Module):
                    if name == "super":
                        then.extend([found.parent] if found.parent else [])
                    else:
                        then.extend([found] if name == "self" else self.lookup(found, name))
                elif found.kind in TYPES:
                    through.append(found)
                    for real in self.behind(found):
                        if isinstance(real, Item):
                            through.append(real)
                            then.extend(real.members.get(name, ()))
            now = tuple(then)
        return tuple(dict.fromkeys([*through, *now]))

    def behind(self, item: Item, depth: int = 0) -> Found:
        """The type that an alias stands for, or else the item itself."""
        if item.kind != "type" or depth > 4:
            return (item,)
        found: Found = ()
        for target in self.resolve(item.module, path_of(item.text.partition("=")[2].strip())):
            if isinstance(target, Item) and target.kind in TYPES:
                found += self.behind(target, depth + 1)
        return found or (OUTSIDE,)

    def follow(self) -> None:
        """Marks what the programs use."""
        for crate in self.crates:
            for item in crate.always_used:
                self.use(item)
            for item in crate.items if crate.is_patch else ():
                if item.is_pub:
                    self.use(item)
            for main in crate.root.own.get("main", ()) if crate.is_program else ():
                self.use(main)
        while self.todo:
            self._follow_names(self.todo.pop())

    def use(self, item: Union[Module, Item, Outside]) -> None:
        """Marks an item, and what is used with it."""
        if not isinstance(item, Item) or item.is_used:
            return
        item.is_used = True
        self.todo.append(item)
        if item.owner:
            self.use(item.owner)
        for impl in item.impls:
            if all(side is None or side.is_used for side in (impl.owner, impl.trait)):
                self.use(impl)
        for name, members in item.members.items() if item.kind in TYPES else ():
            for member in members:
                if member.kind == "call" or self._is_called(member, name):
                    self.use(member)

    def _is_called(self, member: Item, name: str) -> bool:
        callers = self.guesses.get(name, set())
        if member.is_method:
            callers = callers | self.calls.get(name, set())
        return any(member.module.crate in caller.sees for caller in callers)

    def _traits(self, module: Module) -> Dict[str, List[Item]]:
        """The traits whose functions a module can call, by the names of those. One that it imports
        is used: the compiler lets no import stand that nothing needs."""
        if module in self.traits:
            return self.traits[module]
        traits: Dict[str, List[Item]] = {}
        self.traits[module] = traits
        seen, todo = {module}, [module]
        while todo:
            at = todo.pop()
            for name in [*at.own, *at.imports]:
                is_needed = at is module and name in at.imports and name not in at.handed_on
                for found in self.lookup(at, name):
                    if isinstance(found, Item) and found.kind == "trait":
                        if is_needed:
                            self.use(found)
                        for function in FN_NAME_RE.findall(found.text):
                            traits.setdefault(function, []).append(found)
            for target in self._glob_modules(at):
                if target not in seen:
                    seen.add(target)
                    todo.append(target)
        return traits

    def _follow_names(self, item: Item) -> None:
        """Marks what a used item names."""
        text, module = item.text, item.module
        said = self.said.setdefault(module, {})
        traits = self._traits(module)
        for name in set(NAMES_RE.findall(text)):
            is_call = name[-1] in "(:"
            if name[0] == ".":
                if is_call:  # And not a field.
                    self._call(name.strip(".(:"), module)
                continue
            if name[-1] == ":" and name[-2:] != "::" and not name.isupper():
                continue  # The name of a field. In capitals it is a key: `json!({ NAME: value })`.
            name = name.rstrip("(:")
            found = said.get(name)
            if found is None:
                path = name.split("::")
                found = self.resolve(module, path, owner=item.owner)
                if len(path) > 1:
                    if not found and self._is_unknown_type(module, path[0], item):
                        self._guess(path[-1], module.crate)
                    found += tuple(traits.get(path[-1], ()))
                if path[0] != "Self":
                    said[name] = found
            for target in found:
                self.use(target)
        if ">::" in text:
            self._follow_generics(item, text)

    def _is_unknown_type(self, module: Module, name: str, item: Item) -> bool:
        """Whether a name that means nothing here can be a type of ours: a parameter, or one that
        whoever calls the macro has."""
        if self._begin(module, name, is_import=False) or name in PRELUDE or name in module.imports:
            return False
        return name[0].isupper() or item.kind == "macro_rules!"

    def _follow_generics(self, item: Item, text: str) -> None:
        """Marks what `Type::<T>::name` and `<Type as Trait>::name` name."""
        module = item.module
        for found in AFTER_GENERICS_RE.finditer(text):
            depth, at = -1, found.start()
            while depth and at > 0:
                at -= 1
                depth += _angle(text, at)
            before = PATH_BEFORE_RE.search(text, max(0, at - 200), at)
            if before:
                paths = [before.group(1)[:-2].split("::")]
            else:
                inner = SPACES_RE.sub(" ", text[at + 1 : found.start()])
                paths = [path_of(side.strip()) for side in inner.split(" as ")]
            name, is_known = found.group(1), False
            for path in filter(None, paths):
                for target in self.resolve(module, [*path, name], owner=item.owner):
                    is_known = True
                    self.use(target)
                is_known = is_known or not self._is_unknown_type(module, path[0], item)
            if not is_known:
                self._guess(name, module.crate)

    def _call(self, name: str, module: Module) -> None:
        for trait in self._traits(module).get(name, ()):
            self.use(trait)
        self._use_members(self.methods, self.calls, name, module.crate)

    def _guess(self, name: str, crate: Crate) -> None:
        self._use_members(self.members, self.guesses, name, crate)

    def _use_members(
        self, members: Dict[str, List[Item]], users: Dict[str, Set[Crate]], name: str, crate: Crate
    ) -> None:
        """Marks the members of this name that a crate can know, when their types are used. For
        types that come later it notes the crate."""
        noted = users.setdefault(name, set())
        if crate in noted:
            return
        noted.add(crate)
        for member in members.get(name, ()):
            if member.owner and member.owner.is_used and member.module.crate in crate.sees:
                self.use(member)


# The check.


class Unused(NamedTuple):
    """A public item that no program uses."""

    path: str
    name: str
    item: Item


def find_unused(root: pathlib.Path) -> Tuple[List[Unused], List[Item]]:
    """The public items that no program uses, in the order of the list, and all that none uses."""
    crates = read_crates(root)
    if not any(crate.is_program for crate in crates):
        sys.exit(f"FAIL No program is in {', '.join(CRATE_FOLDERS)}: where are they now?")
    Names(crates).follow()
    used: Set[Tuple[str, str]] = set()
    unused: Dict[Tuple[str, str], Item] = {}
    idle: List[Item] = []
    for crate in crates:
        for item in crate.items:
            path = pathlib.Path(os.path.relpath(item.module.file, root)).as_posix()
            if item.is_used:
                used.add((path, item.full_name))
                continue
            idle.append(item)
            if item.is_pub and (item.owner is None or item.owner.is_used):
                unused.setdefault((path, item.full_name), item)
    order = sorted(key for key in unused if key not in used)
    return [Unused(path, name, unused[path, name]) for path, name in order], idle


def named_by(item: Item, idle: Sequence[Item]) -> str:
    """Another unused item that names this one, "" when there is none."""
    word = re.compile(rf"(?<!\w){item.name}(?!\w)")
    for other in idle:
        is_near = other.module.crate is item.module.crate and other.owner is not item
        if is_near and other is not item and word.search(other.text):
            return other.full_name
    return ""


class Entry(NamedTuple):
    """One entry of the list."""

    path: str
    name: str
    line: int


def read_list(text: str) -> Tuple[List[Entry], List[str]]:
    """The entries of the list, and what is wrong with its lines."""
    entries: List[Entry] = []
    errors: List[str] = []
    path = ""
    for number, line in enumerate(text.splitlines(), start=1):
        if not line.strip() or line.startswith("#"):
            continue
        if not line.startswith(" "):
            path = line.strip()
            continue
        found = re.fullmatch(r"  (\w+(?:::\w+)?) - \S.*", line)
        if not found or not path:
            errors.append(f"{LIST_PATH}:{number}: cannot be read: {line.strip()}")
            continue
        entry = Entry(path, found.group(1), number)
        if entries and entry[:2] <= entries[-1][:2]:
            errors.append(
                f"{LIST_PATH}:{number}: {entry.name} is not in its place: the files are in order, "
                "and so are the items of each, every one once"
            )
        entries.append(entry)
    return entries, errors


def shorten(text: str, needless: Set[int]) -> str:
    """The list without some of its lines, and without the files of which none is left."""
    lines = enumerate(text.splitlines(), start=1)
    left = "\n".join(line for number, line in lines if number not in needless)
    parts = re.split(r"\n\n+", left)
    return "\n\n".join(part for part in parts if "\n" in part or part.startswith("#")) + "\n"


def as_entries(unused: Sequence[Unused]) -> str:
    """Unused items as entries of the list, whose reasons are missing."""
    names: Dict[str, List[str]] = {}
    for found in unused:
        names.setdefault(found.path, []).append(f"  {found.name} - ")
    return "\n\n".join("\n".join([path, *lines]) for path, lines in names.items())


HOW_TO_GO_ON = """
Delete it, with what only it uses. When a test names it, the test calls the code that runs in
production instead. What is a real help for tests stands with them, or in the `testkit` or
`testing` module of its crate, behind `#[cfg(any(test, feature = "testkit"))]`. What has to stay
all the same is named in unused_items.txt, beside this script, with the reason: --unlisted prints
the entry to complete."""


def check(root: pathlib.Path) -> Tuple[List[str], int]:
    """What is wrong, line by line, and how many entries the list has."""
    entries, errors = read_list((root / LIST_PATH).read_text(encoding="utf-8"))
    listed = {entry[:2] for entry in entries}
    unused, idle = find_unused(root)
    still = {found[:2] for found in unused}
    wrong: List[str] = []
    for path, name, item in unused:
        if (path, name) not in listed:
            kind = {"fn": "function", "const": "constant"}.get(item.kind, item.kind)
            other = named_by(item, idle)
            also = f", nor {other}, which names it" if other else ""
            wrong.append(f"FAIL {path}:{item.line}: no program uses the {kind} {name}{also}.")
    if wrong:
        wrong.append(HOW_TO_GO_ON)
    needless = [
        f"FAIL {entry.path}: {entry.name} is used now, or gone, and still on line {entry.line} of "
        "the list."
        for entry in entries
        if entry[:2] not in still
    ]
    if needless:
        needless.append("\n--shorten takes them out of unused_items.txt, beside this script.")
    return [*wrong, *needless, *(f"FAIL {error}" for error in errors)], len(entries)


def run_check(root: pathlib.Path) -> int:
    wrong, listed = check(root)
    if wrong:
        print("\n".join(wrong), file=sys.stderr)
        return 1
    print(f"ok  Programs use every public item but the {listed} in the list.")
    return 0


# The unit tests.

# Each case is a program, `shop`, that is built from a library, `store`: the files of both, and what
# no program uses. A file is named from the folder of the library's code, or from the root.
STORE = "rust/crates/store"
MANIFESTS = """
=== rust/Cargo.toml
[workspace]
=== ee/Rust/Cargo.toml
[workspace]
=== rust/bins/shop/Cargo.toml
[package]
name = "shop"
[dependencies]
store = "1"
=== rust/crates/store/Cargo.toml
[package]
name = "store"
"""
SHOP_WITH_OLD_ITEMS = """
=== rust/bins/shop/src/main.rs
fn main() {
    store::new()
}
=== lib.rs
pub fn old() {}

pub fn older() {
    old()
}

pub fn new() {}
"""
CASES: Sequence[Tuple[str, str, str]] = [
    (
        "each kind of item",
        """
=== rust/bins/shop/src/main.rs
use store::{Kind, Named, Order, Orders, Page, LIMIT, NAME};

fn main() {
    let order = Order::new(LIMIT + Order::MAX);
    let orders: Orders = vec![order.next(), store::first()];
    let named: &dyn Named = &Page;
    println!("{}", orders.len() + NAME.len() + Kind::Open as usize + named.length());
}
=== lib.rs
pub const LIMIT: u8 = 1;
pub const OLD_LIMIT: u8 = 2;
pub static NAME: &str = "a";
pub static OLD_NAME: &str = "b";
pub struct Order(u8);
pub struct Page;
pub struct OldPage;
pub enum Kind {
    Open,
}
pub enum OldKind {
    Open,
}
pub type Orders = Vec<Order>;
pub type OldOrders = Vec<Order>;
pub trait Named {
    fn length(&self) -> usize;
}
pub trait OldNamed {
    fn length(&self) -> usize;
}

impl Named for Page {
    fn length(&self) -> usize {
        lengths()
    }
}

impl OldPage {
    pub fn new() -> OldPage {
        OldPage
    }
}

impl Order {
    pub const MAX: u8 = 3;
    pub const OLD_MAX: u8 = 4;

    pub fn new(at: u8) -> Self {
        Self(at)
    }

    pub const fn next(&self) -> Self {
        Self(self.0 + 1)
    }

    pub async fn flush(&self) {}
}

pub fn first() -> Order {
    Order(0)
}

pub async fn last() -> Order {
    Order(9)
}

pub fn lengths() -> usize {
    1
}

pub(crate) fn seen_by_the_compiler() {}
""",
        "OLD_LIMIT OLD_NAME OldKind OldNamed OldOrders OldPage Order::OLD_MAX Order::flush last",
    ),
    (
        "names in a format string, and no others in a string; a constant as a key",
        """
=== rust/bins/shop/src/main.rs
fn main() {
    store::print(1);
}
=== lib.rs
pub const TABLE: &str = "a";
pub const COLUMN: &str = "b";
pub const WIDTH: usize = 9;
pub const DIGITS: usize = 2;
pub const IN_BRACES: &str = "c";
pub const AFTER_BRACES: &str = "c";
pub const IN_WORDS: &str = "d";
pub const KEY: &str = "f";

// NOT_IN_A_COMMENT { NOT_IN_A_COMMENT }
pub const NOT_IN_A_COMMENT: &str = "e";

pub fn print(at: f64) {
    let query = format!(r#"SELECT "{COLUMN:?}" FROM "{TABLE}""#);
    let path = "( {";
    println!("{query} {at:>WIDTH$.DIGITS$} {{IN_BRACES}} IN_WORDS {{{AFTER_BRACES}}}");
    json!({ KEY: path })
}
""",
        "IN_BRACES IN_WORDS NOT_IN_A_COMMENT",
    ),
    (
        "a name that is imported under another one, or only handed on",
        """
=== rust/bins/shop/src/main.rs
use store::price as cost;
use store::{list::{self as lists, Total as Sum}, tax};

fn main() {
    let sum: Sum = cost() + lists::length() + tax();
}
=== lib.rs
pub mod list;
mod tax;
pub use list::{handed_on, handed_on as and_renamed, Total};
pub use tax::tax;

pub fn price() -> u32 {
    1
}
=== tax.rs
pub fn tax() -> u32 {
    1
}
=== list.rs
pub type Total = u32;

pub fn length() -> u32 {
    1
}

pub fn handed_on() {}
""",
        "handed_on",
    ),
    (
        "names in attributes",
        """
=== rust/bins/shop/src/main.rs
fn main() {
    let order: store::Order = read();
}
=== lib.rs
mod days {
    pub fn serialize() {}
    pub fn deserialize() {}
    pub fn shown() {}
}

#[derive(Deserialize, Args)]
#[serde(from = "OrderRow", rename = "renamed")]
pub struct Order {
    #[serde(default = "crate::first", skip_serializing_if = "Order::is_first")]
    #[arg(default_value_t = LIMIT, value_parser = parse_limit)]
    at: u32,
    #[serde(with = "days")]
    day: u32,
}

impl Order {
    pub fn is_first(at: &u32) -> bool {
        *at == 0
    }
}

pub struct OrderRow;
pub const LIMIT: u32 = 1;

pub fn first() -> u32 {
    0
}

pub fn parse_limit(text: &str) -> u32 {
    0
}

pub fn renamed() {}
""",
        "renamed shown",
    ),
    (
        "traits, whose methods nothing calls by the trait's name",
        """
=== rust/bins/shop/src/main.rs
use store::Priced as _;

fn main() {
    println!("{}", 1u32.price());
    store::run();
}
=== lib.rs
pub trait Priced {
    fn price(&self) -> u32;
}

impl Priced for u32 {
    fn price(&self) -> u32 {
        price_of(*self)
    }
}

pub fn price_of(at: u32) -> u32 {
    at
}

pub trait Shown {
    fn show(&self) -> String;
}

pub struct Page;

impl Shown for Page {
    fn show(&self) -> String {
        shown()
    }
}

impl std::fmt::Display for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(displayed())
    }
}

pub trait Saved {
    fn save(&self);
}

impl Saved for Page {
    fn save(&self) {
        saved()
    }
}

pub fn run() {
    Page.show();
}

pub fn shown() -> String {
    String::new()
}

pub fn displayed() -> &'static str {
    ""
}

pub fn saved() {}
""",
        "Saved saved",
    ),
    (
        "macros, and the types they make",
        """
=== rust/bins/shop/src/main.rs
fn main() {
    store::log!("a");
    let kind = store::Kind::first();
}
=== lib.rs
#[macro_export]
macro_rules! log {
    ($text:expr) => {
        $crate::write_line($text)
    };
}

kinds! {
    Kind { Open => open_name }
}

impl Kind {
    pub fn first() -> Kind {
        Kind::Open
    }

    pub fn last() -> Kind {
        Kind::Open
    }
}

pub fn write_line(text: &str) {}

pub fn open_name() -> &'static str {
    ""
}

pub fn no_macro() {}
""",
        "Kind::last no_macro",
    ),
    (
        "code for another system and for tests",
        """
=== rust/bins/shop/src/main.rs
fn main() {
    store::run();
}
=== lib.rs
#[cfg(windows)]
mod windows;
#[cfg(any(test, target_os = "macos"))]
mod macos;
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
#[cfg(all(test, unix))]
use for_tests as shown;

pub fn run() {
    #[cfg(windows)]
    windows::start();
    #[cfg(target_os = "macos")]
    macos::start();
    #[cfg(test)]
    for_tests();
    #[cfg(not(test))]
    in_production();
    let order = Order {
        at: 1,
        #[cfg(test)]
        seen: for_tests(),
    };
}

pub struct Order {
    at: u32,
}

pub fn on_windows() {}

pub fn on_macos() {}

pub fn in_production() {}

pub fn for_tests() {}

#[cfg(feature = "testing")]
pub fn a_help_for_tests() {
    for_tests()
}

#[test]
fn it_runs() {
    for_tests()
}

#[cfg(test)]
mod tests {
    use super::for_tests;

    #[test]
    fn it_runs() {
        for_tests()
    }
}
=== windows.rs
pub fn start() {
    crate::on_windows()
}
=== macos.rs
pub fn start() {
    crate::on_macos()
}
=== testkit.rs
pub fn start() {
    crate::for_tests()
}
""",
        "for_tests",
    ),
    (
        "several items with one name",
        """
=== rust/bins/shop/src/main.rs
use store::orders::list;

fn main() {
    let count = list();
    let page = store::Page { size: count };
    println!("{}", page.size + store::Order::total());
}
=== lib.rs
pub mod invoices;
pub mod orders;

pub struct Page {
    pub size: u32,
}

impl Page {
    pub fn size(&self) -> u32 {
        self.size
    }

    pub fn total() -> u32 {
        1
    }
}

pub struct Order;

impl Order {
    pub fn total() -> u32 {
        total()
    }
}

pub fn total() -> u32 {
    1
}
=== orders.rs
pub fn list() -> u32 {
    1
}

pub fn count() -> u32 {
    1
}
=== invoices.rs
pub fn list() -> u32 {
    crate::orders::count()
}
""",
        "Page::size Page::total count list",
    ),
    (
        "a function and a module with one name, of which a glob brings one",
        """
=== rust/bins/shop/src/main.rs
fn main() {
    store::start();
}
=== lib.rs
mod invoices;
mod leave;
mod page;

pub use leave::*;

pub fn start() {
    page::open();
    invoices::open();
}
=== leave.rs
pub fn leave() {}

pub fn page() {}
=== page.rs
use super::leave;

pub fn open() {
    leave();
}

pub fn print() {}
=== invoices.rs
use super::*;

fn page() {}

pub fn open() {
    page();
    page::print();
}
""",
        "page",
    ),
    (
        "what only unused items use, themselves among them",
        """
=== rust/bins/shop/src/main.rs
fn main() {}
=== lib.rs
pub struct Store {
    log: Log,
}

pub struct Log;

impl Store {
    pub fn new() -> Store {
        Store { log: Log }
    }
}

pub fn even(at: u32) -> bool {
    at == 0 || odd(at - 1)
}

pub fn odd(at: u32) -> bool {
    at != 0 && even(at - 1)
}
""",
        "Log Store even odd",
    ),
    (
        "modules in files, and names that a glob brings",
        """
=== rust/bins/shop/src/main.rs
fn main() {
    store::parts::run();
}
=== lib.rs
pub mod parts;
mod words;
#[path = "elsewhere/other.rs"]
mod other;
pub(crate) use words::*;

pub fn from_the_root() {}
=== parts/mod.rs
#[path = "../elsewhere/beside.rs"]
mod beside;
mod inner;
mod wide {
    pub fn go() {
        super::inner::go()
    }
}
use crate::*;

pub fn run() {
    use self::inner::called as named;
    named();
    word();
    wide::go();
    beside::go();
    crate::other::go();
}

pub fn above() {}
=== parts/inner.rs
use super::*;

pub fn go() {
    above();
    from_the_root();
}

pub fn called() {}

pub fn not_called() {}
=== words.rs
pub fn word() {}

pub fn no_word() {}
=== elsewhere/beside.rs
pub fn go() {}

pub fn beside_it() {}
=== elsewhere/other.rs
mod deeper;

pub fn go() {
    deeper::go()
}
=== elsewhere/deeper.rs
pub fn go() {}

pub fn stay() {}
""",
        "beside_it no_word not_called stay",
    ),
    (
        "names behind generics, aliases and parameters",
        """
=== rust/bins/shop/src/main.rs
use store::{Made, Reader, Short, Store};

fn make<T: Made>() -> T {
    T::made()
}

fn main() {
    let store = Store::<u8>::open();
    let short = Short::brief();
    let read = <Store<u8> as Reader>::read(&store);
    let page: store::Page = make();
    let list = Vec::<u8>::with_capacity(1);
}
=== lib.rs
pub struct Store<T>(T);
pub type Short = Store<u8>;
pub struct Page;
pub trait Reader {
    fn read(&self) {}
}
pub trait Made {
    fn made() -> Self;
}

impl<T: Fn(u8) -> u8> Reader for Store<T> {}

impl<T> Store<T> {
    pub fn open() -> Self {
        Self::closed().opened()
    }

    pub fn closed() -> Self {
        todo!()
    }

    pub fn opened(self) -> Self {
        self
    }

    pub fn brief() {}

    pub fn with_capacity(at: usize) {}
}

impl Page {
    pub fn made() -> Page {
        Page
    }
}
""",
        "Store::with_capacity",
    ),
    (
        "crates: what they can know, the renamed, the replaced, and one that only tests have",
        """
=== rust/Cargo.toml
[workspace.dependencies]
kept = { package = "keep", version = "1" }
[patch.crates-io]
theirs = { path = "crates/theirs" }
=== rust/bins/shop/Cargo.toml
[package]
name = "shop"
[dependencies]
kept.workspace = true
kit = { version = "1", optional = true }
[dev-dependencies]
store = "1"
[features]
testkit = ["dep:kit"]
=== rust/crates/keep/Cargo.toml
[package]
name = "keep"
=== rust/crates/kit/Cargo.toml
[package]
name = "kit"
=== rust/crates/theirs/Cargo.toml
[package]
name = "theirs"
[dependencies]
store = "1"
=== rust/bins/shop/src/main.rs
fn main() {
    let item = kept::Item;
    item.close();
}
=== lib.rs
pub struct Safe;

impl Safe {
    pub fn close(&self) {}
}

pub fn open() -> Safe {
    Safe
}
=== rust/crates/keep/src/lib.rs
pub struct Item;

impl Item {
    pub fn close(&self) {}

    pub fn open(&self) {}
}
=== rust/crates/kit/src/lib.rs
pub fn a_help_for_tests() {}
=== rust/crates/theirs/src/lib.rs
pub fn called_by_others() {
    store::open();
}
""",
        "Item::open Safe::close",
    ),
]


def write_files(root: pathlib.Path, text: str) -> None:
    """Writes the files of a case."""
    for part in re.split(r"^=== ", text, flags=re.M)[1:]:
        name, _, content = part.partition("\n")
        path = root / (name if name.startswith(("rust/", "ee/")) else f"{STORE}/src/{name}")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")


def run_self_test() -> int:
    failed: List[str] = []
    for title, files, expected in CASES:
        with tempfile.TemporaryDirectory() as folder:
            root = pathlib.Path(folder)
            write_files(root, MANIFESTS + files)
            names = sorted(found.name for found in find_unused(root)[0])
        if names != sorted(expected.split()):
            failed.append(f"{title}: expected {sorted(expected.split())}, got {names}")

    text = """# A comment.

a/a.rs
  LIMIT - leftover
  Store::open - the docs name it

b/b.rs
  list - leftover

c/c.rs
  list - leftover
"""
    entries, errors = read_list(text)
    names = [f"{entry.path} {entry.name}" for entry in entries]
    if names != ["a/a.rs LIMIT", "a/a.rs Store::open", "b/b.rs list", "c/c.rs list"] or errors:
        failed.append(f"a list: got {names}, {errors}")
    expected = text.replace("  LIMIT - leftover\n", "").replace("b/b.rs\n  list - leftover\n\n", "")
    if shorten(text, {4, 8}) != expected:
        failed.append(f"a shorter list: got {shorten(text, {4, 8})!r}")
    _, errors = read_list("b.rs\n  b - leftover\n  a - leftover\n  c -\na.rs\n  a - leftover\n")
    if [error.split(":")[1] for error in errors] != ["3", "4", "6"]:
        failed.append(f"a list with mistakes: got {errors}")

    path = STORE + "/src/lib.rs"
    with tempfile.TemporaryDirectory() as folder:
        root = pathlib.Path(folder)
        write_files(root, MANIFESTS + SHOP_WITH_OLD_ITEMS)
        for listed, expected_lines in (
            ("old older", []),
            (
                "",
                [
                    f"FAIL {path}:1: no program uses the function old, nor older, which names it.",
                    f"FAIL {path}:3: no program uses the function older.",
                ],
            ),
            (
                "gone new old older",
                [
                    f"FAIL {path}: gone is used now, or gone, and still on line 2 of the list.",
                    f"FAIL {path}: new is used now, or gone, and still on line 3 of the list.",
                ],
            ),
        ):
            entries_of = "".join(f"  {name} - leftover\n" for name in listed.split())
            write_files(root, f"=== {LIST_PATH}\n{path}\n{entries_of}")
            lines = [line for line in check(root)[0] if line.startswith("FAIL")]
            if lines != expected_lines:
                failed.append(f"the check with {listed!r} in the list: got {lines}")

    for line in failed:
        print("FAIL self-test " + line, file=sys.stderr)
    if failed:
        return 1
    print(f"ok  {len(CASES) + 6} self-tests passed.")
    return 0


def main(argv: Sequence[str]) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--unlisted", action="store_true", help="Print unlisted items as entries.")
    parser.add_argument("--shorten", action="store_true", help="Take needless entries out.")
    parser.add_argument("--self-test", action="store_true", help="Run this script's unit tests.")
    args = parser.parse_args(argv)
    root = pathlib.Path(__file__).resolve().parents[2]
    if args.self_test and run_self_test():
        return 1
    if not (root / "ee" / "Rust").is_dir():
        print("ok  Not checked: without ee/ nobody can say what its programs use.")
        return 0
    if not args.unlisted and not args.shorten:
        return run_check(root)
    text = (root / LIST_PATH).read_text(encoding="utf-8")
    entries, _ = read_list(text)
    unused, _ = find_unused(root)
    if args.unlisted:
        listed = {entry[:2] for entry in entries}
        print(as_entries([found for found in unused if found[:2] not in listed]))
    else:
        still = {found[:2] for found in unused}
        needless = {entry.line for entry in entries if entry[:2] not in still}
        (root / LIST_PATH).write_text(shorten(text, needless), encoding="utf-8")
        print(f"ok  {len(needless)} entries taken out of {LIST_PATH}.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
