#!/usr/bin/env python3
"""Checks production Rust sources for stale porting claims and untagged dead Node paths.

Modes:
  --self-test   Runs unit tests for this script's scanners before scanning the tree.

Fails if:
  1. Production Rust code or comments contain stale `not ported yet` / `this port cannot judge`
     claims (outside the temporary allowlist).
  2. Production Rust comments add new references to removed Node-era file paths
     (`packages/...`, `ee/...`, `agents/...`, `Scripts/...`) without tagging them with
     release `18.7.6` or commit `9d77202ce4e`, above the shrinking per-file baseline in
     `rust/scripts/historical_node_paths.txt`.

Needs Python 3.8 or later and zero third-party packages.
"""

import argparse
import pathlib
import re
import sys
import tempfile
from typing import Dict, FrozenSet, List, Sequence, Tuple

# Stale porting claims that must not reappear in production Rust code or comments (#21828).
STALE_NOT_PORTED_RE = re.compile(
    r"\b(?:not ported yet|not ported to rust yet|not served by this server yet|this port cannot judge)\b",
    re.IGNORECASE,
)

# Temporary allowlist for `NotPortedWorkspaceMessaging` until its cleanup lands.
STALE_NOT_PORTED_ALLOWLIST: FrozenSet[str] = frozenset(
    {
        "rust/crates/ou-db-pg/src/workspace_messaging.rs",
    }
)

# Repo-relative legacy Node/script file paths cited inside Rust comments.
COMMENT_REPO_PATH_RE = re.compile(
    r"(?<![A-Za-z0-9_./-])((?:packages|ee|agents|Scripts)/[A-Za-z0-9_./-]+\.(?:ts|tsx|js|ejs))(?![A-Za-z0-9_./-])"
)
HISTORICAL_NODE_TAG_RE = re.compile(r"\b(?:18\.7\.6|9d77202ce4e)\b")


def is_test_only_path(path: pathlib.Path) -> bool:
    name = path.name
    if name == "tests.rs" or name.endswith("_tests.rs") or name.endswith("_test.rs"):
        return True
    parts = path.parts
    return "tests" in parts


def strip_line_comment_and_strings(line: str) -> str:
    """Strips `//...` comments and double-quoted string literals for brace counting."""
    out: List[str] = []
    in_str = False
    escape = False
    i = 0
    n = len(line)
    while i < n:
        ch = line[i]
        if in_str:
            if escape:
                escape = False
            elif ch == "\\":
                escape = True
            elif ch == '"':
                in_str = False
        else:
            if ch == '"':
                in_str = True
            elif ch == "/" and i + 1 < n and line[i + 1] == "/":
                break
            else:
                out.append(ch)
        i += 1
    return "".join(out)


def extract_comment_text(line: str) -> str:
    """Returns the `//...` comment slice of a Rust source line, skipping string literals."""
    in_str = False
    escape = False
    i = 0
    n = len(line)
    while i < n:
        ch = line[i]
        if in_str:
            if escape:
                escape = False
            elif ch == "\\":
                escape = True
            elif ch == '"':
                in_str = False
        else:
            if ch == '"':
                in_str = True
            elif ch == "/" and i + 1 < n and line[i + 1] == "/":
                return line[i:]
        i += 1
    return ""


def find_stale_comment_issues(
    text: str,
    root: pathlib.Path,
) -> Tuple[List[Tuple[int, str]], List[Tuple[int, str]]]:
    """Scans production Rust source lines for stale `not ported yet` phrases and
    untagged comments citing removed Node-era file paths.
    """
    stale_phrases: List[Tuple[int, str]] = []
    missing_paths: List[Tuple[int, str]] = []

    prod_lines = text.splitlines()
    cfg_test_skip = False
    cfg_test_depth = 0
    in_block_comment = False

    for lineno, line in enumerate(prod_lines, start=1):
        stripped = line.strip()
        if not in_block_comment and stripped.startswith("#[cfg(test)]"):
            cfg_test_skip = True
            cfg_test_depth = 0
            continue
        if cfg_test_skip:
            code = strip_line_comment_and_strings(line)
            if "{" in code:
                cfg_test_depth += code.count("{") - code.count("}")
                if cfg_test_depth <= 0:
                    cfg_test_skip = False
            elif ";" in code and cfg_test_depth == 0:
                cfg_test_skip = False
            continue

        if "/*" in line and "*/" not in line:
            in_block_comment = True
        if in_block_comment:
            if "*/" in line:
                in_block_comment = False
            continue

        m = STALE_NOT_PORTED_RE.search(line)
        if m:
            stale_phrases.append((lineno, m.group(0)))

        comment = extract_comment_text(line)
        if comment and not HISTORICAL_NODE_TAG_RE.search(comment):
            for pm in COMMENT_REPO_PATH_RE.finditer(comment):
                rel_target = pm.group(1)
                if not (root / rel_target).exists():
                    missing_paths.append((lineno, rel_target))

    return stale_phrases, missing_paths


def load_historical_node_path_baseline(root: pathlib.Path) -> Dict[str, int]:
    """Loads the shrinking per-file baseline of legacy untagged Node path comments."""
    baseline_path = root / "rust" / "scripts" / "historical_node_paths.txt"
    counts: Dict[str, int] = {}
    if not baseline_path.is_file():
        return counts
    for raw in baseline_path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) == 2 and parts[1].isdigit():
            counts[parts[0]] = int(parts[1])
    return counts


def check_stale_comments(root: pathlib.Path) -> int:
    """Checks production Rust files for stale `not ported yet` claims and new
    untagged comments citing removed Node-era file paths (#21828).
    """
    scan_roots = [
        root / "rust" / "crates",
        root / "rust" / "bins",
    ]
    ee_root = root / "ee" / "Rust"
    if ee_root.is_dir():
        scan_roots.append(ee_root)

    baseline = load_historical_node_path_baseline(root)
    checked_files = 0
    phrase_failures: List[str] = []
    path_failures: List[str] = []

    for base in scan_roots:
        if not base.is_dir():
            continue
        for src_dir in sorted(base.glob("*/src")):
            if not src_dir.is_dir():
                continue
            for rs_file in sorted(src_dir.rglob("*.rs")):
                if is_test_only_path(rs_file):
                    continue
                rel = rs_file.relative_to(root).as_posix()
                text = rs_file.read_text(encoding="utf-8", errors="replace")
                checked_files += 1
                stale_phrases, missing_paths = find_stale_comment_issues(text, root)
                if stale_phrases and rel not in STALE_NOT_PORTED_ALLOWLIST:
                    for lineno, phrase in stale_phrases:
                        phrase_failures.append(
                            "{}:{}: stale porting claim `{}`".format(rel, lineno, phrase)
                        )
                allowed = baseline.get(rel, 0)
                if len(missing_paths) > allowed:
                    sample = ", ".join(
                        "L{} `{}`".format(ln, p) for ln, p in missing_paths[:5]
                    )
                    path_failures.append(
                        "{}: {} untagged missing Node path(s) (baseline {}): {} "
                        "(tag historical references with `18.7.6` or `9d77202ce4e`)".format(
                            rel, len(missing_paths), allowed, sample
                        )
                    )

    if phrase_failures or path_failures:
        for msg in phrase_failures + path_failures:
            print("FAIL: " + msg, file=sys.stderr)
        return 1

    print(
        "ok  0 stale porting claims and 0 new untagged dead Node paths across {} source files.".format(
            checked_files
        )
    )
    return 0


def run_self_test() -> int:
    """Runs unit tests for the stale comment and dead Node path scanner."""
    with tempfile.TemporaryDirectory() as folder:
        tmp_root = pathlib.Path(folder)
        live_file = tmp_root / "packages" / "Common" / "Types" / "Email.ts"
        live_file.parent.mkdir(parents=True, exist_ok=True)
        live_file.write_text("export {};\n", encoding="utf-8")

        cases: Sequence[Tuple[str, str, List[int], List[int]]] = [
            (
                "stale not ported yet in comment and string",
                "// This feature is not ported yet.\n"
                'const MSG: &str = "criteria not ported yet";\n',
                [1, 2],
                [],
            ),
            (
                "stale this port cannot judge",
                "/// A criteria this port cannot judge.\nfn ok() {}\n",
                [1],
                [],
            ),
            (
                "existing repo path in comment is allowed",
                "// Mirrors packages/Common/Types/Email.ts\nfn ok() {}\n",
                [],
                [],
            ),
            (
                "missing Node path tagged with 18.7.6 is allowed",
                "// Node 18.7.6 packages/Common/Server/Services/Old.ts\nfn ok() {}\n",
                [],
                [],
            ),
            (
                "missing Node path without tag is flagged",
                "// Mirrors packages/Common/Server/Services/Old.ts\nfn ok() {}\n",
                [],
                [1],
            ),
            (
                "cfg(test) block ignored by stale comment scanner",
                "#[cfg(test)]\nmod tests {\n"
                "    // packages/Common/Server/Services/Old.ts is not ported yet\n"
                "    fn t() {}\n}\n",
                [],
                [],
            ),
        ]
        for name, src, expected_phrase_lines, expected_path_lines in cases:
            phrases, paths = find_stale_comment_issues(src, tmp_root)
            actual_phrase_lines = [ln for ln, _ in phrases]
            actual_path_lines = [ln for ln, _ in paths]
            if (
                actual_phrase_lines != expected_phrase_lines
                or actual_path_lines != expected_path_lines
            ):
                print(
                    "FAIL self-test {!r}: expected ({}, {}), got ({}, {})".format(
                        name,
                        expected_phrase_lines,
                        expected_path_lines,
                        actual_phrase_lines,
                        actual_path_lines,
                    ),
                    file=sys.stderr,
                )
                return 1

    print("ok  {} stale-comment self-tests passed.".format(len(cases)))
    return 0


def main(argv: Sequence[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run built-in unit tests before scanning the workspace.",
    )
    args = parser.parse_args(argv)

    if args.self_test:
        rc = run_self_test()
        if rc != 0:
            return rc

    root = pathlib.Path(__file__).resolve().parents[2]
    return check_stale_comments(root)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
