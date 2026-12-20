#!/usr/bin/env python3
"""Guard checks that keep OneUptime's Rust workspaces free of suppressed dead code
and unreachable `pub` regressions (#14410).

Modes:
  --check-dead-code       (default when no mode flag is passed)
                          Fails if any production Rust file under `rust/crates/*/src`,
                          `rust/bins/*/src`, or `ee/Rust/*/src` (when `ee/` is present)
                          suppresses `dead_code` with `#[allow(...dead_code...)]`,
                          `#![allow(...dead_code...)]`, or
                          `#[cfg_attr(..., allow(...dead_code...))]`.
  --check-unreachable-pub Runs `cargo clippy --lib -p <crate>... -- -D warnings
                          -D unreachable-pub` across every clean library crate in
                          `rust/Cargo.toml` (all workspace library crates outside
                          `UNREACHABLE_PUB_BASELINE`), reusing the job's `RUSTFLAGS`
                          dependency cache.
  --self-test             Runs unit tests for this script's scanner.

Needs Python 3.8 or later and zero third-party packages.
"""

import argparse
import os
import pathlib
import re
import subprocess
import sys
from typing import List, Sequence, Tuple

# Library crates that still have pre-existing `unreachable_pub` warnings as of
# #14410. Shrink this list as each crate's visibility is tightened; new crates
# and all other workspace crates are checked automatically.
UNREACHABLE_PUB_BASELINE = frozenset(
    {
        "oneuptime",
        "ou-ai",
        "ou-app",
        "ou-base-api",
        "ou-cli",
        "ou-domain-core",
        "ou-domain-incidents",
        "ou-domain-platform",
        "ou-frontend-host",
        "ou-model-hooks",
        "ou-probe",
        "ou-resource-policy",
        "ou-runbook",
        "ou-security",
        "ou-security-connectors",
        "ou-telemetry",
        "ou-workflow",
    }
)

SKIP_FILE_NAMES = frozenset({"tests.rs", "test_support.rs", "test_pki.rs"})
SKIP_DIR_NAMES = frozenset({"tests", "benches", "examples"})

DEAD_CODE_ALLOW_RE = re.compile(
    r"#!?\[\s*(?:cfg_attr\s*\([^]]*,\s*)?allow\s*\([^)]*\bdead_code\b",
    re.DOTALL,
)
CFG_TEST_RE = re.compile(r"^\s*#\[\s*cfg\s*\(\s*test\s*\)\s*\]\s*$")
MOD_DECL_RE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*")


def repo_root() -> pathlib.Path:
    """Repository root: two levels above `rust/scripts/check_rust_hygiene.py`."""
    return pathlib.Path(__file__).resolve().parents[2]


def is_test_only_path(path: pathlib.Path) -> bool:
    name = path.name
    if name in SKIP_FILE_NAMES or name.endswith("_tests.rs") or name.endswith("_testing.rs"):
        return True
    return any(part in SKIP_DIR_NAMES for part in path.parts)


def strip_line_comment_and_strings(line: str) -> str:
    """Strips `//` comments and double-quoted string contents for brace/attribute scanning."""
    out: List[str] = []
    i = 0
    n = len(line)
    in_string = False
    while i < n:
        ch = line[i]
        if in_string:
            if ch == "\\" and i + 1 < n:
                i += 2
                continue
            if ch == '"':
                in_string = False
                out.append('"')
            i += 1
            continue
        if ch == "/" and i + 1 < n and line[i + 1] == "/":
            break
        if ch == '"':
            in_string = True
            out.append('"')
            i += 1
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def scan_source_for_dead_code_allows(source: str) -> List[Tuple[int, str]]:
    """Returns `(line_number, snippet)` for every `allow(...dead_code...)` outside
    `#[cfg(test)] mod ... { ... }` blocks and comments.
    """
    lines = source.splitlines()
    findings: List[Tuple[int, str]] = []

    pending_cfg_test = False
    in_cfg_test_mod = False
    cfg_test_brace_depth = 0
    waiting_cfg_test_open_brace = False

    attr_buf = ""
    attr_start_line = 0
    attr_bracket_depth = 0

    for lineno, raw_line in enumerate(lines, 1):
        code = strip_line_comment_and_strings(raw_line)
        stripped = code.strip()

        if in_cfg_test_mod:
            opens = code.count("{")
            closes = code.count("}")
            if waiting_cfg_test_open_brace:
                if opens > 0:
                    waiting_cfg_test_open_brace = False
                    cfg_test_brace_depth += opens - closes
                    if cfg_test_brace_depth <= 0:
                        in_cfg_test_mod = False
                        cfg_test_brace_depth = 0
                elif ";" in code:
                    # External `#[cfg(test)] mod tests;` declaration.
                    in_cfg_test_mod = False
                    waiting_cfg_test_open_brace = False
            else:
                cfg_test_brace_depth += opens - closes
                if cfg_test_brace_depth <= 0:
                    in_cfg_test_mod = False
                    cfg_test_brace_depth = 0
            continue

        if CFG_TEST_RE.match(stripped):
            pending_cfg_test = True
            continue

        if pending_cfg_test:
            if MOD_DECL_RE.match(stripped):
                pending_cfg_test = False
                if ";" in code and "{" not in code:
                    # External `#[cfg(test)] mod foo;`
                    continue
                in_cfg_test_mod = True
                opens = code.count("{")
                closes = code.count("}")
                if opens > 0:
                    waiting_cfg_test_open_brace = False
                    cfg_test_brace_depth = opens - closes
                    if cfg_test_brace_depth <= 0:
                        in_cfg_test_mod = False
                        cfg_test_brace_depth = 0
                else:
                    waiting_cfg_test_open_brace = True
                    cfg_test_brace_depth = 0
                continue
            if stripped == "" or stripped.startswith("#["):
                # Another attribute on the same `#[cfg(test)]` item; still inspect
                # attributes below unless it precedes a `mod` block.
                pass
            else:
                pending_cfg_test = False

        if attr_bracket_depth > 0:
            attr_buf += "\n" + code
            attr_bracket_depth += code.count("[") - code.count("]")
            if attr_bracket_depth <= 0:
                if DEAD_CODE_ALLOW_RE.search(attr_buf):
                    findings.append((attr_start_line, lines[attr_start_line - 1].strip()))
                attr_buf = ""
                attr_bracket_depth = 0
            continue

        if "#[" in code or "#![" in code:
            start_idx = code.find("#[")
            inner_idx = code.find("#![")
            if inner_idx != -1 and (start_idx == -1 or inner_idx < start_idx):
                start_idx = inner_idx
            fragment = code[start_idx:]
            depth = fragment.count("[") - fragment.count("]")
            if depth <= 0:
                if DEAD_CODE_ALLOW_RE.search(fragment):
                    findings.append((lineno, raw_line.strip()))
            else:
                attr_buf = fragment
                attr_start_line = lineno
                attr_bracket_depth = depth

    return findings


def check_dead_code(root: pathlib.Path) -> int:
    """Checks production Rust source files for `allow(...dead_code...)` suppressions."""
    scan_roots = [
        root / "rust" / "crates",
        root / "rust" / "bins",
    ]
    ee_root = root / "ee" / "Rust"
    if ee_root.is_dir():
        scan_roots.append(ee_root)

    checked_files = 0
    violations: List[Tuple[str, int, str]] = []
    for base in scan_roots:
        if not base.is_dir():
            continue
        for src_dir in sorted(base.glob("*/src")):
            if not src_dir.is_dir():
                continue
            for rs_file in sorted(src_dir.rglob("*.rs")):
                if is_test_only_path(rs_file):
                    continue
                checked_files += 1
                text = rs_file.read_text(encoding="utf-8", errors="replace")
                for lineno, snippet in scan_source_for_dead_code_allows(text):
                    rel = rs_file.relative_to(root).as_posix()
                    violations.append((rel, lineno, snippet))

    if violations:
        print(
            "FAIL: found {} production `allow(dead_code)` suppression(s):".format(
                len(violations)
            ),
            file=sys.stderr,
        )
        for rel, lineno, snippet in violations:
            print("  {}:{}: {}".format(rel, lineno, snippet), file=sys.stderr)
        print(
            "Delete unused code, gate test-only helpers behind `#[cfg(test)]`, "
            "or prefix intentionally retained guard/serde fields with `_`.",
            file=sys.stderr,
        )
        return 1

    print(
        "ok  0 production allow(dead_code) suppressions across {} source files.".format(
            checked_files
        )
    )
    return 0


def parse_workspace_library_crates(rust_dir: pathlib.Path) -> List[str]:
    """Reads `rust/Cargo.toml` workspace members and returns package names that have a library target."""
    manifest = (rust_dir / "Cargo.toml").read_text(encoding="utf-8")
    members_match = re.search(r"members\s*=\s*\[(.*?)\]", manifest, re.DOTALL)
    if not members_match:
        raise RuntimeError("Could not parse `workspace.members` from rust/Cargo.toml")

    member_paths = re.findall(r'"([^"]+)"', members_match.group(1))
    lib_crates: List[str] = []
    for rel_member in member_paths:
        crate_dir = rust_dir / rel_member
        cargo_toml = crate_dir / "Cargo.toml"
        if not cargo_toml.is_file():
            raise RuntimeError("Workspace member missing Cargo.toml: {}".format(rel_member))
        cargo_text = cargo_toml.read_text(encoding="utf-8")
        has_lib = (crate_dir / "src" / "lib.rs").is_file() or bool(
            re.search(r"^\s*\[lib\]\s*$", cargo_text, re.MULTILINE)
        )
        if not has_lib:
            continue
        pkg_match = re.search(
            r'\[package\][^\[]*?\bname\s*=\s*"([^"]+)"',
            cargo_text,
            re.DOTALL,
        )
        if not pkg_match:
            raise RuntimeError("Could not parse `[package].name` from {}".format(cargo_toml))
        lib_crates.append(pkg_match.group(1))

    return sorted(lib_crates)


def check_unreachable_pub(root: pathlib.Path) -> int:
    """Runs `cargo clippy --lib -- -D warnings -D unreachable-pub` on every clean library crate."""
    rust_dir = root / "rust"
    lib_crates = parse_workspace_library_crates(rust_dir)
    lib_crate_set = set(lib_crates)

    stale_baseline = sorted(UNREACHABLE_PUB_BASELINE - lib_crate_set)
    if stale_baseline:
        print(
            "FAIL: UNREACHABLE_PUB_BASELINE names crate(s) not in rust/Cargo.toml: {}".format(
                ", ".join(stale_baseline)
            ),
            file=sys.stderr,
        )
        return 1

    clean_crates = [c for c in lib_crates if c not in UNREACHABLE_PUB_BASELINE]
    cmd = ["cargo", "clippy", "--lib", "--no-deps"]
    for crate in clean_crates:
        cmd.extend(["-p", crate])
    cmd.extend(["--", "-D", "warnings", "-D", "unreachable-pub"])

    print(
        "Checking -D unreachable-pub across {} clean workspace library crates "
        "({} baseline crate(s) excluded)...".format(
            len(clean_crates), len(UNREACHABLE_PUB_BASELINE)
        ),
        flush=True,
    )
    env = os.environ.copy()
    env.setdefault("RUSTFLAGS", "-D warnings")
    done = subprocess.run(cmd, cwd=str(rust_dir), env=env)
    if done.returncode != 0:
        print(
            "FAIL: unreachable `pub` item(s) detected in clean crate(s). "
            "Tighten visibility to `pub(crate)`/`pub(super)` or re-export the item.",
            file=sys.stderr,
        )
        return done.returncode

    print(
        "ok  0 unreachable_pub violations across {} clean workspace library crates.".format(
            len(clean_crates)
        )
    )
    return 0


def run_self_test() -> int:
    """Verifies the `dead_code` scanner handles comments, multi-line attributes, and cfg(test)."""
    cases: Sequence[Tuple[str, str, List[int]]] = [
        (
            "single-line allow",
            "#[allow(dead_code)]\nfn unused() {}\n",
            [1],
        ),
        (
            "inner crate allow",
            "#![allow(unused_variables, dead_code)]\n",
            [1],
        ),
        (
            "cfg_attr allow",
            "#[cfg_attr(not(test), allow(dead_code))]\nfn helper() {}\n",
            [1],
        ),
        (
            "multiline allow",
            "#[allow(\n    clippy::all,\n    dead_code,\n)]\nfn helper() {}\n",
            [1],
        ),
        (
            "commented allow ignored",
            "// #[allow(dead_code)]\n/// #[allow(dead_code)]\nfn real() {}\n",
            [],
        ),
        (
            "string literal ignored",
            'const EXAMPLE: &str = "#[allow(dead_code)]";\n',
            [],
        ),
        (
            "cfg(test) mod block ignored, code after still scanned",
            (
                "fn ok() {}\n"
                "#[cfg(test)]\n"
                "mod tests {\n"
                "    #[allow(dead_code)]\n"
                "    fn fixture() { let _ = { 1 }; }\n"
                "}\n"
                "#[allow(dead_code)]\n"
                "fn leaked_after_tests() {}\n"
            ),
            [7],
        ),
        (
            "external cfg(test) mod declaration does not swallow rest of file",
            (
                "#[cfg(test)]\n"
                "mod tests;\n"
                "#[allow(dead_code)]\n"
                "fn still_production() {}\n"
            ),
            [3],
        ),
        (
            "cfg(test) free function with allow(dead_code) is caught",
            (
                "#[cfg(test)]\n"
                "#[allow(dead_code)]\n"
                "fn unused_test_helper() {}\n"
            ),
            [2],
        ),
    ]
    for name, src, expected_lines in cases:
        actual_lines = [line for line, _ in scan_source_for_dead_code_allows(src)]
        if actual_lines != expected_lines:
            print(
                "FAIL self-test {!r}: expected lines {}, got {}".format(
                    name, expected_lines, actual_lines
                ),
                file=sys.stderr,
            )
            return 1
    print("ok  {} self-tests passed.".format(len(cases)))
    return 0


def main(argv: Sequence[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check-dead-code",
        action="store_true",
        help="Fail on production `allow(dead_code)` suppressions.",
    )
    parser.add_argument(
        "--check-unreachable-pub",
        action="store_true",
        help="Run `cargo clippy --lib -- -D unreachable-pub` on clean workspace library crates.",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run built-in unit tests for the scanner.",
    )
    args = parser.parse_args(argv)

    run_dead_code = args.check_dead_code or (
        not args.check_unreachable_pub and not args.self_test
    )

    root = repo_root()
    if args.self_test:
        rc = run_self_test()
        if rc != 0:
            return rc
    if run_dead_code:
        rc = check_dead_code(root)
        if rc != 0:
            return rc
    if args.check_unreachable_pub:
        rc = check_unreachable_pub(root)
        if rc != 0:
            return rc
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
