#!/usr/bin/env python3
"""Enforces that production Rust code reads stored secrets through `ou_crypto::read_stored_value`
or `ou_crypto::try_read_stored_value` (#21823).

Low-level decryption primitives (`decrypt_with_rotation`, `decrypt_strict`, `ou_crypto::decrypt`)
handle raw OpenSSL SaltedAES ciphertexts without unwrapping legacy `HashedString` envelopes,
passing through legacy plaintext columns, or rejecting empty wrong-key decrypts consistently.

Allowed callers in production code:
  - `rust/crates/ou-crypto/` (defines the primitives)
  - `decrypt_strict` ONLY in key-verification, rotation, and migration tooling:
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

RE_DECRYPT_WITH_ROTATION = re.compile(r"\bdecrypt_with_rotation\b")
RE_DECRYPT_STRICT = re.compile(r"\bdecrypt_strict\b")
RE_OU_CRYPTO_DECRYPT_CALL = re.compile(r"\bou_crypto::decrypt\s*\(")
RE_OU_CRYPTO_DECRYPT_IMPORT = re.compile(r"\buse\s+ou_crypto::(?:\{[^}]*\bdecrypt\b[^}]*\}|decrypt\b)")


def check_source(rel_path: str, source: str) -> List[Tuple[int, str]]:
    """Checks one production Rust file's source and returns `(line_no, reason)` findings."""
    if rel_path.startswith("rust/crates/ou-crypto/"):
        return []
    if is_test_only_path(pathlib.Path(rel_path)):
        return []
    if "decrypt" not in source:
        return []

    stripped = strip_rust_comments_and_literals(source)
    prod_lines, _ = split_prod_and_test_lines(stripped)
    findings: List[Tuple[int, str]] = []

    for line_no, line in prod_lines:
        if RE_DECRYPT_WITH_ROTATION.search(line):
            findings.append(
                (
                    line_no,
                    "uses `decrypt_with_rotation`; use `ou_crypto::read_stored_value` or "
                    "`ou_crypto::try_read_stored_value` instead (#21823)",
                )
            )
        if RE_DECRYPT_STRICT.search(line) and rel_path not in DECRYPT_STRICT_ALLOWED:
            findings.append(
                (
                    line_no,
                    "uses `decrypt_strict` outside key-check/rotation/migration tooling; "
                    "use `ou_crypto::read_stored_value` or `ou_crypto::try_read_stored_value` (#21823)",
                )
            )
        if RE_OU_CRYPTO_DECRYPT_CALL.search(line) or RE_OU_CRYPTO_DECRYPT_IMPORT.search(line):
            findings.append(
                (
                    line_no,
                    "uses `ou_crypto::decrypt` directly; use `ou_crypto::read_stored_value` or "
                    "`ou_crypto::try_read_stored_value` instead (#21823)",
                )
            )

    return findings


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
        "pub fn f() { let _ = decrypt_with_rotation(\"a\", \"b\", None); }\n",
    ) == []

    assert check_source(
        "rust/crates/ou-ops/src/encryption_key_check.rs",
        "pub fn f() { let _ = decrypt_strict(\"a\", \"b\"); }\n",
    ) == []

    # decrypt_strict outside allowlist is caught.
    bad_strict = check_source(
        "rust/crates/ou-domain-platform/src/foo.rs",
        "pub fn f() { let _ = ou_crypto::decrypt_strict(\"a\", \"b\"); }\n",
    )
    assert len(bad_strict) == 1 and bad_strict[0][0] == 1, bad_strict

    # decrypt_with_rotation anywhere outside ou-crypto (even in allowlisted decrypt_strict files) is caught.
    bad_rot = check_source(
        "rust/crates/ou-ops/src/encryption_key_check.rs",
        "use ou_crypto::decrypt_with_rotation;\n",
    )
    assert len(bad_rot) == 1 and bad_rot[0][0] == 1, bad_rot

    # Direct ou_crypto::decrypt call or import is caught.
    bad_raw = check_source(
        "ee/Rust/ou-ee/src/foo.rs",
        "pub fn f() { let _ = ou_crypto::decrypt(\"a\", \"b\"); }\n",
    )
    assert len(bad_raw) == 1, bad_raw
    bad_import = check_source(
        "rust/crates/ou-workers/src/foo.rs",
        "use ou_crypto::{encrypt, decrypt};\n",
    )
    assert len(bad_import) == 1, bad_import

    # read_stored_value, try_read_stored_value, comments, and #[cfg(test)] blocks are allowed.
    ok_src = """\
use ou_crypto::{read_stored_value, try_read_stored_value};

// Mentioning decrypt_with_rotation or decrypt_strict in a comment is fine.
pub fn f(s: &str) -> Option<String> {
    let _ = try_read_stored_value(s, "k", None);
    read_stored_value(s, "k", None)
}

#[cfg(test)]
mod tests {
    #[test]
    fn t() {
        let _ = ou_crypto::decrypt_with_rotation("a", "b", None);
        let _ = ou_crypto::decrypt("a", "b");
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
