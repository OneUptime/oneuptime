//! Guard test enforcing `#21823`: production Rust code outside `ou-crypto` must read stored
//! secrets through `ou_crypto::read_stored_value` or `ou_crypto::try_read_stored_value`, never by
//! calling `decrypt_with_rotation`, `ou_crypto::decrypt`, or `decrypt_strict` directly (with
//! `decrypt_strict` allowlisted only for key-check, rotation, and migration tooling).

use std::fs;
use std::path::{Path, PathBuf};

const DECRYPT_STRICT_ALLOWED: &[&str] = &[
    "rust/crates/ou-ops/src/encryption_key_check.rs",
    "rust/crates/ou-ops/src/encryption_secret.rs",
    "rust/crates/ou-ops/src/encryption_secret/rotation.rs",
    "rust/crates/ou-setup/src/global_config.rs",
    "rust/crates/ou-setup/src/key_check.rs",
    "rust/crates/ou-setup/src/startup.rs",
    "rust/bins/oneuptime/src/migrate.rs",
];

fn workspace_repo_root() -> Result<PathBuf, String> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("cannot resolve repo root from {}", manifest_dir.display()))
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|e| format!("read_dir {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read_dir entry {}: {e}", dir.display()))?;
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if path.is_dir() {
            if matches!(name_str.as_ref(), "target" | ".git" | "node_modules") {
                continue;
            }
            collect_rs_files(&path, out)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn is_test_only_file(rel: &str) -> bool {
    let file_name = Path::new(rel)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    file_name == "tests.rs"
        || file_name.ends_with("_tests.rs")
        || file_name.ends_with("_test.rs")
        || rel.contains("/tests/")
        || rel.contains("/testing/")
        || file_name.contains("testing")
}

/// Strips `//` line comments, `/* ... */` block comments, and `"..."` string literals while
/// preserving line count so reported line numbers stay exact.
fn strip_comments_and_strings(source: &str) -> String {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    let mut block_depth: usize = 0;
    let mut in_line_comment = false;
    let mut in_string = false;

    while i < len {
        let ch = bytes[i];
        if in_line_comment {
            if ch == b'\n' {
                in_line_comment = false;
                out.push('\n');
            } else {
                out.push(' ');
            }
            i += 1;
            continue;
        }
        if block_depth > 0 {
            if ch == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                block_depth += 1;
                out.push_str("  ");
                i += 2;
            } else if ch == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                block_depth -= 1;
                out.push_str("  ");
                i += 2;
            } else {
                out.push(if ch == b'\n' { '\n' } else { ' ' });
                i += 1;
            }
            continue;
        }
        if in_string {
            if ch == b'\\' && i + 1 < len {
                out.push(' ');
                out.push(if bytes[i + 1] == b'\n' { '\n' } else { ' ' });
                i += 2;
            } else if ch == b'"' {
                in_string = false;
                out.push(' ');
                i += 1;
            } else {
                out.push(if ch == b'\n' { '\n' } else { ' ' });
                i += 1;
            }
            continue;
        }
        if ch == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            in_line_comment = true;
            out.push_str("  ");
            i += 2;
        } else if ch == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            block_depth = 1;
            out.push_str("  ");
            i += 2;
        } else if ch == b'"' {
            in_string = true;
            out.push(' ');
            i += 1;
        } else {
            out.push(char::from(ch));
            i += 1;
        }
    }
    out
}

/// Returns `(1-based line number, stripped line)` for lines outside `#[cfg(test)]` items.
fn production_lines(stripped: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut pending_cfg_test = false;
    let mut skip_depth: usize = 0;

    for (idx, line) in stripped.lines().enumerate() {
        let trimmed = line.trim();
        let opens = line.bytes().filter(|&b| b == b'{').count();
        let closes = line.bytes().filter(|&b| b == b'}').count();

        if skip_depth > 0 {
            skip_depth = skip_depth.saturating_add(opens).saturating_sub(closes);
            continue;
        }
        if trimmed.starts_with("#[cfg(test)]")
            || trimmed.starts_with("#[cfg(all(test,")
            || trimmed.starts_with("#[cfg(any(test,")
        {
            pending_cfg_test = true;
            continue;
        }
        if pending_cfg_test {
            if trimmed.starts_with("#[") || trimmed.is_empty() {
                continue;
            }
            if opens > 0 {
                pending_cfg_test = false;
                skip_depth = opens.saturating_sub(closes);
                continue;
            }
            if trimmed.ends_with(';') {
                pending_cfg_test = false;
                continue;
            }
            continue;
        }
        out.push((idx + 1, line));
    }
    out
}

fn contains_ident(line: &str, ident: &str) -> bool {
    let bytes = line.as_bytes();
    let needle = ident.as_bytes();
    let mut start = 0;
    while let Some(pos) = line[start..].find(ident) {
        let abs = start + pos;
        let before_ok = abs == 0 || !is_ident_byte(bytes[abs - 1]);
        let after = abs + needle.len();
        let after_ok = after >= bytes.len() || !is_ident_byte(bytes[after]);
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn check_production_file(rel: &str, source: &str) -> Vec<String> {
    if rel.starts_with("rust/crates/ou-crypto/")
        || is_test_only_file(rel)
        || !source.contains("decrypt")
    {
        return Vec::new();
    }
    let stripped = strip_comments_and_strings(source);
    let mut violations = Vec::new();
    for (line_no, line) in production_lines(&stripped) {
        if contains_ident(line, "decrypt_with_rotation") {
            violations.push(format!(
                "{rel}:{line_no}: uses `decrypt_with_rotation`; use `ou_crypto::read_stored_value` or `ou_crypto::try_read_stored_value`"
            ));
        }
        if contains_ident(line, "decrypt_strict") && !DECRYPT_STRICT_ALLOWED.contains(&rel) {
            violations.push(format!(
                "{rel}:{line_no}: uses `decrypt_strict` outside key-check/rotation/migration tooling"
            ));
        }
        if line.contains("ou_crypto::decrypt(") {
            violations.push(format!(
                "{rel}:{line_no}: calls `ou_crypto::decrypt` directly; use `ou_crypto::read_stored_value` or `ou_crypto::try_read_stored_value`"
            ));
        }
    }
    violations
}

#[test]
fn stored_secret_reads_use_read_stored_value_across_workspace() -> Result<(), String> {
    // Self-check that the guard catches violations before scanning the repo.
    assert_eq!(
        check_production_file(
            "rust/crates/ou-workers/src/sample.rs",
            "fn f() { let _ = ou_crypto::decrypt_with_rotation(\"a\", \"b\", None); }\n"
        )
        .len(),
        1
    );
    assert_eq!(
        check_production_file(
            "rust/crates/ou-workers/src/sample.rs",
            "fn f() { let _ = ou_crypto::decrypt_strict(\"a\", \"b\"); }\n"
        )
        .len(),
        1
    );
    assert_eq!(
        check_production_file(
            "rust/crates/ou-workers/src/sample.rs",
            "fn f() { let _ = ou_crypto::decrypt(\"a\", \"b\"); }\n"
        )
        .len(),
        1
    );
    assert!(check_production_file(
        "rust/crates/ou-workers/src/sample.rs",
        "// decrypt_with_rotation in comment\nfn f() { let _ = ou_crypto::read_stored_value(\"a\", \"b\", None); }\n#[cfg(test)]\nmod tests { fn t() { let _ = ou_crypto::decrypt_with_rotation(\"a\", \"b\", None); } }\n"
    )
    .is_empty());

    let root = workspace_repo_root()?;
    let mut files = Vec::new();
    collect_rs_files(&root.join("rust/crates"), &mut files)?;
    collect_rs_files(&root.join("rust/bins"), &mut files)?;
    // Keep `rust/` testable without `ee/` present.
    let ee_root = root.join("ee/Rust");
    if ee_root.is_dir() {
        collect_rs_files(&ee_root, &mut files)?;
    }
    files.sort();

    let mut violations = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&root)
            .map_err(|e| format!("strip_prefix {}: {e}", file.display()))?
            .to_string_lossy()
            .replace('\\', "/");
        if !format!("/{rel}").contains("/src/") {
            continue;
        }
        let source =
            fs::read_to_string(&file).map_err(|e| format!("read {}: {e}", file.display()))?;
        violations.extend(check_production_file(&rel, &source));
    }

    assert!(
        violations.is_empty(),
        "Unauthorized direct low-level decrypt calls in production code (#21823):\n{}",
        violations.join("\n")
    );
    Ok(())
}
