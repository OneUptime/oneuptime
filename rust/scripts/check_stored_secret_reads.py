#!/usr/bin/env python3
"""Enforces that production Rust code reads stored secrets through `ou_crypto::read_stored_value`
or `ou_crypto::try_read_stored_value` (#21823).

`ou_crypto::decrypt_strict` reads a raw OpenSSL SaltedAES ciphertext with one secret: it knows
nothing of a previous secret, of legacy `HashedString` envelopes, or of a value that was stored
before its column was kept encrypted, and says nothing of why it could not read one.

Allowed callers in production code:
  - `rust/crates/ou-crypto/` (defines it)
  - key-verification, rotation, and migration tooling:
      * `rust/crates/ou-ops/src/encryption_key_check.rs`
      * `rust/crates/ou-ops/src/encryption_secret.rs`
      * `rust/crates/ou-ops/src/encryption_secret/rotation.rs`
      * `rust/crates/ou-setup/src/global_config.rs`
      * `rust/crates/ou-setup/src/key_check.rs`
      * `rust/crates/ou-setup/src/startup.rs`
      * `rust/bins/oneuptime/src/migrate.rs`

Modes:
  (none)        Checks production `src/` across `rust/` and `ee/Rust/` (when present).
  --self-test   Runs unit tests for this scanner, then checks the repository.

Needs Python 3.8 or later and zero third-party packages.
"""

import argparse
import os
import pathlib
import re
import sys
from typing import FrozenSet, List, Tuple

from check_rust_hygiene import (
    is_test_only_path,
    repo_root,
    split_prod_and_test_lines,
    strip_rust_comments_and_literals,
)

DECRYPT_STRICT_ALLOWED: FrozenSet[str] = frozenset(
    {
        "rust/crates/ou-ops/src/encryption_key_check.rs",
        "rust/crates/ou-ops/src/encryption_secret.rs",
        "rust/crates/ou-ops/src/encryption_secret/rotation.rs",
        "rust/crates/ou-setup/src/global_config.rs",
        "rust/crates/ou-setup/src/key_check.rs",
        "rust/crates/ou-setup/src/startup.rs",
        "rust/bins/oneuptime/src/migrate.rs",
    }
)

RE_DECRYPT_STRICT = re.compile(r"\bdecrypt_strict\b")


def check_source(rel_path: str, source: str) -> List[Tuple[int, str]]:
    """Checks one production Rust file's source and returns `(line_no, reason)` findings."""
    if rel_path.startswith("rust/crates/ou-crypto/") or rel_path in DECRYPT_STRICT_ALLOWED:
        return []
    if is_test_only_path(pathlib.Path(rel_path)):
        return []
    if "decrypt_strict" not in source:
        return []

    stripped = strip_rust_comments_and_literals(source)
    prod_lines, _ = split_prod_and_test_lines(stripped)
    return [
        (
            line_no,
            "uses `decrypt_strict` outside key-check/rotation/migration tooling; "
            "use `ou_crypto::read_stored_value` or `ou_crypto::try_read_stored_value` (#21823)",
        )
        for line_no, line in prod_lines
        if RE_DECRYPT_STRICT.search(line)
    ]


def scan_repo(root: pathlib.Path) -> List[Tuple[str, int, str]]:
    """Scans production `.rs` files in `rust/` and `ee/Rust/` (when present)."""
    violations: List[Tuple[str, int, str]] = []
    scan_roots = [root / "rust" / "crates", root / "rust" / "bins"]
    ee_root = root / "ee" / "Rust"
    if ee_root.is_dir():
        scan_roots.append(ee_root)

    for base in scan_roots:
        if not base.is_dir():
            continue
        for dirpath, dirnames, filenames in os.walk(base):
            dirnames[:] = sorted(
                d for d in dirnames if d not in {"target", ".git", "node_modules"}
            )
            for name in sorted(filenames):
                if not name.endswith(".rs"):
                    continue
                rs_file = pathlib.Path(dirpath) / name
                rel = rs_file.relative_to(root).as_posix()
                if "/src/" not in f"/{rel}":
                    continue
                source = rs_file.read_text(encoding="utf-8")
                for line_no, reason in check_source(rel, source):
                    violations.append((rel, line_no, reason))
    return violations


def run_self_tests() -> None:
    """Unit tests for the stored-secret reader guard."""
    assert check_source(
        "rust/crates/ou-crypto/src/lib.rs",
        "pub fn f() { let _ = decrypt_strict(\"a\", \"b\"); }\n",
    ) == []

    assert check_source(
        "rust/crates/ou-ops/src/encryption_key_check.rs",
        "pub fn f() { let _ = decrypt_strict(\"a\", \"b\"); }\n",
    ) == []

    # Anywhere else a call and an import are caught.
    for source in (
        "pub fn f() { let _ = ou_crypto::decrypt_strict(\"a\", \"b\"); }\n",
        "use ou_crypto::{decrypt_strict, encrypt};\n",
    ):
        for path in ("rust/crates/ou-domain-platform/src/foo.rs", "ee/Rust/ou-ee/src/foo.rs"):
            found = check_source(path, source)
            assert len(found) == 1 and found[0][0] == 1, found

    # read_stored_value, try_read_stored_value, comments, and #[cfg(test)] blocks are allowed.
    ok_src = """\
use ou_crypto::{read_stored_value, try_read_stored_value};

// Mentioning decrypt_strict in a comment is fine.
pub fn f(s: &str) -> Option<String> {
    let _ = try_read_stored_value(s, "k", None);
    read_stored_value(s, "k", None)
}

#[cfg(test)]
mod tests {
    #[test]
    fn t() {
        let _ = ou_crypto::decrypt_strict("a", "b");
    }
}
"""
    assert check_source("rust/crates/ou-workers/src/ok.rs", ok_src) == []


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run built-in scanner tests before checking the repository.",
    )
    args = parser.parse_args()

    if args.self_test:
        run_self_tests()

    violations = scan_repo(repo_root())
    if violations:
        for rel, line_no, reason in violations:
            print(f"{rel}:{line_no}: {reason}", file=sys.stderr)
        print(
            f"\ncheck_stored_secret_reads: {len(violations)} violation(s) found.",
            file=sys.stderr,
        )
        return 1

    print("check_stored_secret_reads: OK (0 violations)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
