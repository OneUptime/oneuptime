#!/usr/bin/env python3
"""Guards against adding new duplicate copies of small shared Rust helpers (#21825).

The nine frequently re-implemented helpers tracked here (`js_number`, `is_uuid`,
`is_truthy`, `encode_uri_component`, `sha256_hex`, `plural`, `is_valid_email`,
`describe_duration`, `escape_like`) should live in one shared crate (such as
`ou-config::js`, `ou-http-kit::uri`, or `ou-crypto`) rather than being copied
into new files.

Modes:
  --self-test       Runs unit tests for this script's scanner before scanning the tree.
  --write-baseline  Rewrites `rust/scripts/duplicate_helpers_baseline.txt` from the tree.

Needs Python 3.8 or later and zero third-party packages.
"""

import argparse
import pathlib
import re
import sys
import tempfile
from typing import Dict, List, Mapping, Sequence, Tuple

# Helper name -> (canonical repo-relative file path or None, canonical usage hint).
GUARDED_HELPERS: Dict[str, Tuple[str, str]] = {
    "js_number": (
        "rust/crates/ou-config/src/js.rs",
        "use ou_config::js::number",
    ),
    "is_uuid": (
        "rust/crates/ou-config/src/js.rs",
        "use ou_config::js::is_uuid",
    ),
    "is_truthy": (
        "rust/crates/ou-config/src/js.rs",
        "use ou_config::js::truthy",
    ),
    "encode_uri_component": (
        "rust/crates/ou-http-kit/src/uri.rs",
        "use ou_http_kit::encode_uri_component",
    ),
    "sha256_hex": (
        "rust/crates/ou-crypto/src/lib.rs",
        "use ou_crypto::sha256_hex",
    ),
    "is_valid_email": (
        "rust/crates/ou-config/src/js.rs",
        "use ou_config::js::is_valid_email (or is_valid_email_strict)",
    ),
    "plural": (
        "",
        "reuse an existing formatter or shared helper instead of adding a new `fn plural`",
    ),
    "describe_duration": (
        "",
        "reuse an existing duration helper instead of adding a new `fn describe_duration`",
    ),
    "escape_like": (
        "",
        "reuse an existing SQL LIKE escaper instead of adding a new `fn escape_like`",
    ),
}

HELPER_FN_RE = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:const\s+)?fn\s+("
    + "|".join(sorted(GUARDED_HELPERS.keys()))
    + r")\b"
)


def is_test_only_path(path: pathlib.Path) -> bool:
    name = path.name
    if name == "tests.rs" or name.endswith("_tests.rs") or name.endswith("_test.rs"):
        return True
    return "tests" in path.parts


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


def find_helper_definitions(text: str) -> List[Tuple[int, str]]:
    """Returns `(lineno, helper_name)` for guarded helper `fn` definitions in production code."""
    hits: List[Tuple[int, str]] = []
    cfg_test_skip = False
    cfg_test_seen_brace = False
    cfg_test_depth = 0
    in_block_comment = False

    for lineno, line in enumerate(text.splitlines(), start=1):
        stripped = line.strip()
        if not in_block_comment and stripped.startswith("#[cfg(test)]"):
            cfg_test_skip = True
            cfg_test_seen_brace = False
            cfg_test_depth = 0
            continue
        if cfg_test_skip:
            code = strip_line_comment_and_strings(line)
            if "{" in code or "}" in code:
                if "{" in code:
                    cfg_test_seen_brace = True
                cfg_test_depth += code.count("{") - code.count("}")
                if cfg_test_seen_brace and cfg_test_depth <= 0:
                    cfg_test_skip = False
            elif ";" in code and not cfg_test_seen_brace:
                cfg_test_skip = False
            continue

        if "/*" in line and "*/" not in line:
            in_block_comment = True
        if in_block_comment:
            if "*/" in line:
                in_block_comment = False
            continue

        m = HELPER_FN_RE.match(line)
        if m:
            hits.append((lineno, m.group(1)))

    return hits


def scan_tree(root: pathlib.Path) -> Tuple[int, Dict[Tuple[str, str], List[int]]]:
    """Scans production Rust files and returns `(checked_files, {(name, rel_path): [lines]})`."""
    scan_roots = [
        root / "rust" / "crates",
        root / "rust" / "bins",
    ]
    ee_root = root / "ee" / "Rust"
    if ee_root.is_dir():
        scan_roots.append(ee_root)

    checked_files = 0
    found: Dict[Tuple[str, str], List[int]] = {}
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
                for lineno, name in find_helper_definitions(text):
                    canonical_file, _ = GUARDED_HELPERS[name]
                    if canonical_file and rel == canonical_file:
                        continue
                    found.setdefault((name, rel), []).append(lineno)
    return checked_files, found


def load_baseline(root: pathlib.Path) -> Dict[Tuple[str, str], int]:
    """Loads the shrinking baseline of legacy duplicate helper definitions."""
    baseline_path = root / "rust" / "scripts" / "duplicate_helpers_baseline.txt"
    allowed: Dict[Tuple[str, str], int] = {}
    if not baseline_path.is_file():
        return allowed
    for raw in baseline_path.read_text(encoding="utf-8").splitlines():
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split("\t")
        if len(parts) == 3 and parts[2].isdigit():
            allowed[(parts[0], parts[1])] = int(parts[2])
    return allowed


def write_baseline(root: pathlib.Path) -> int:
    """Rewrites `rust/scripts/duplicate_helpers_baseline.txt` from the current tree."""
    checked, found = scan_tree(root)
    baseline_path = root / "rust" / "scripts" / "duplicate_helpers_baseline.txt"
    lines = [
        "# Shrinking baseline of pre-existing duplicate small helper definitions (#21825).",
        "# Format: <helper_name><TAB><repo-relative-path><TAB><count>",
        "# New copies are refused by `rust/scripts/check_duplicate_helpers.py`.",
    ]
    total = 0
    for (name, rel), linenos in sorted(found.items()):
        lines.append(f"{name}\t{rel}\t{len(linenos)}")
        total += len(linenos)
    baseline_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(
        f"wrote {baseline_path.relative_to(root).as_posix()} "
        f"({total} legacy copies across {len(found)} file/helper pairs, {checked} files scanned)."
    )
    return 0


def check_duplicate_helpers(root: pathlib.Path, *, quiet: bool = False) -> int:
    """Checks that no new duplicate copies of guarded helpers were introduced."""
    checked, found = scan_tree(root)
    baseline = load_baseline(root)
    failures: List[str] = []

    for (name, rel), linenos in sorted(found.items()):
        allowed = baseline.get((name, rel), 0)
        if len(linenos) > allowed:
            _, hint = GUARDED_HELPERS[name]
            line_list = ", ".join(f"L{ln}" for ln in linenos)
            failures.append(
                f"{rel}: `{name}` defined {len(linenos)} time(s) ({line_list}), "
                f"baseline allows {allowed}; {hint}"
            )

    if failures:
        if not quiet:
            print(
                "FAIL: new duplicate helper definition(s) found (#21825):",
                file=sys.stderr,
            )
            for failure in failures:
                print(f"  {failure}", file=sys.stderr)
        return 1

    total_legacy = sum(len(v) for v in found.values())
    if not quiet:
        print(
            f"ok  0 new duplicate helper definitions across {checked} production Rust files "
            f"({total_legacy} legacy baseline copies remaining across {len(GUARDED_HELPERS)} guarded names)."
        )
    return 0


def run_self_tests() -> None:
    """Unit tests for `find_helper_definitions` and `check_duplicate_helpers`."""
    # 1. Production definition is detected; #[cfg(test)] and block comments are ignored.
    sample = """
fn is_uuid(s: &str) -> bool { s.len() == 36 }
/* fn is_truthy(v: &str) -> bool { true } */
#[cfg(test)]
mod tests {
    fn is_valid_email(s: &str) -> bool { s.contains('@') }
}
pub(crate) fn encode_uri_component(s: &str) -> String { s.to_owned() }
"""
    hits = find_helper_definitions(sample)
    assert hits == [(2, "is_uuid"), (8, "encode_uri_component")], f"unexpected hits: {hits}"

    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        (root / "rust" / "scripts").mkdir(parents=True)
        # Canonical file is always allowed without baseline.
        js_file = root / "rust" / "crates" / "ou-config" / "src" / "js.rs"
        js_file.parent.mkdir(parents=True)
        js_file.write_text(
            "pub fn is_valid_email(raw: &str) -> bool { !raw.is_empty() }\n"
            "pub fn is_uuid(id: &str) -> bool { id.len() == 36 }\n",
            encoding="utf-8",
        )
        # Existing baseline copy is allowed.
        other = root / "rust" / "crates" / "ou-sample" / "src" / "lib.rs"
        other.parent.mkdir(parents=True)
        other.write_text(
            "fn is_uuid(id: &str) -> bool { id.len() == 36 }\n",
            encoding="utf-8",
        )
        baseline = root / "rust" / "scripts" / "duplicate_helpers_baseline.txt"
        baseline.write_text(
            "is_uuid\trust/crates/ou-sample/src/lib.rs\t1\n",
            encoding="utf-8",
        )
        assert check_duplicate_helpers(root, quiet=True) == 0, "canonical + baseline must pass"

        # Removing a baseline copy (shrinking) must still pass.
        other.write_text("pub fn ok() {}\n", encoding="utf-8")
        assert check_duplicate_helpers(root, quiet=True) == 0, "shrinking below baseline must pass"

        # Adding a brand-new copy in a non-canonical file must fail.
        other.write_text(
            "fn is_valid_email(raw: &str) -> bool { raw.contains('@') }\n",
            encoding="utf-8",
        )
        assert check_duplicate_helpers(root, quiet=True) == 1, "new duplicate helper must fail"

        # Moving it under #[cfg(test)] must pass again.
        other.write_text(
            "#[cfg(test)]\nmod tests {\n    fn is_valid_email(raw: &str) -> bool { raw.contains('@') }\n}\n",
            encoding="utf-8",
        )
        assert check_duplicate_helpers(root, quiet=True) == 0, "test-only helper must pass"

    print("ok  check_duplicate_helpers.py self-tests passed.")


def main(argv: Sequence[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run self-tests before scanning the repository.",
    )
    parser.add_argument(
        "--write-baseline",
        action="store_true",
        help="Rewrite rust/scripts/duplicate_helpers_baseline.txt from the current tree.",
    )
    args = parser.parse_args(argv)

    if args.self_test:
        run_self_tests()

    root = pathlib.Path(__file__).resolve().parents[2]
    if args.write_baseline:
        return write_baseline(root)
    return check_duplicate_helpers(root)


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
