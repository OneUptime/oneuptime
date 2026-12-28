//! Guard refusing new production `EnvSource::from_process_env()` calls outside binary
//! entrypoints (`#21824`).
//!
//! Calling `from_process_env()` inside library code re-reads every `*_FILE` secret from disk and
//! often hides read failures behind `.unwrap_or_default()`, causing inconsistent secrets across a
//! running server. Existing sites are tracked in the shrinking baseline
//! `rust/scripts/process_env_baseline.txt`; new calls must accept `&EnvSource` from the caller.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> Result<PathBuf, String> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(3)
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("cannot resolve repo root from {}", manifest.display()))
}

fn is_test_only_path(path: &Path) -> bool {
    if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
        if name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_test.rs") {
            return true;
        }
    }
    path.components().any(|c| c.as_os_str() == "tests")
}

fn strip_comments_and_strings(line: &str, in_block_comment: &mut bool) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_str = false;
    let mut escape = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if *in_block_comment {
            if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                *in_block_comment = false;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if in_str {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
        } else if b == b'"' {
            in_str = true;
            i += 1;
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            break;
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            *in_block_comment = true;
            i += 2;
        } else {
            out.push(char::from(b));
            i += 1;
        }
    }
    out
}

fn find_process_env_calls(text: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    let mut cfg_test_skip = false;
    let mut cfg_test_seen_brace = false;
    let mut cfg_test_depth: i32 = 0;
    let mut in_block_comment = false;

    for (idx, line) in text.lines().enumerate() {
        let lineno = idx + 1;
        let trimmed = line.trim();
        if !in_block_comment
            && (trimmed.starts_with("#[cfg(test)]")
                || trimmed.starts_with(r#"#[cfg(any(test, feature = "test"#))
        {
            cfg_test_skip = true;
            cfg_test_seen_brace = false;
            cfg_test_depth = 0;
            continue;
        }
        let code = strip_comments_and_strings(line, &mut in_block_comment);
        if cfg_test_skip {
            if code.contains('{') || code.contains('}') {
                if code.contains('{') {
                    cfg_test_seen_brace = true;
                }
                let opens = i32::try_from(code.bytes().filter(|&b| b == b'{').count()).unwrap_or(0);
                let closes =
                    i32::try_from(code.bytes().filter(|&b| b == b'}').count()).unwrap_or(0);
                cfg_test_depth += opens - closes;
                if cfg_test_seen_brace && cfg_test_depth <= 0 {
                    cfg_test_skip = false;
                }
            } else if code.contains(';') && !cfg_test_seen_brace {
                cfg_test_skip = false;
            }
            continue;
        }

        if code.contains("from_process_env(") && !code.contains("fn from_process_env(") {
            hits.push(lineno);
        }
    }
    hits
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("read_dir {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn load_baseline(path: &Path) -> Result<BTreeMap<String, usize>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut map = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split('\t');
        let Some(rel) = parts.next() else {
            continue;
        };
        let Some(count_str) = parts.next() else {
            continue;
        };
        let count: usize = count_str
            .parse()
            .map_err(|e| format!("invalid baseline count `{count_str}` for {rel}: {e}"))?;
        map.insert(rel.to_owned(), count);
    }
    Ok(map)
}

#[test]
fn scanner_catches_new_production_calls_and_ignores_test_blocks_and_comments() {
    let sample = r#"
fn helper() {
    let _ = EnvSource::from_process_env();
}
// EnvSource::from_process_env() in a comment is ignored
/* EnvSource::from_process_env() in a block comment */
#[cfg(test)]
mod tests {
    fn test_helper() {
        let _ = EnvSource::from_process_env();
    }
}
fn after_test_mod() {
    let _ = EnvSource::from_process_env();
}
"#;
    assert_eq!(find_process_env_calls(sample), vec![3, 14]);
}

#[test]
fn no_new_from_process_env_calls_in_library_crates() -> Result<(), String> {
    let root = repo_root()?;
    let baseline = load_baseline(&root.join("rust/scripts/process_env_baseline.txt"))?;

    let mut scan_roots = vec![root.join("rust/crates")];
    let ee_root = root.join("ee/Rust");
    if ee_root.is_dir() {
        scan_roots.push(ee_root);
    }

    let mut failures = Vec::new();
    for base in scan_roots {
        let entries =
            fs::read_dir(&base).map_err(|e| format!("read_dir {}: {e}", base.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("entry: {e}"))?;
            let src_dir = entry.path().join("src");
            if !src_dir.is_dir() {
                continue;
            }
            let mut rs_files = Vec::new();
            collect_rs_files(&src_dir, &mut rs_files)?;
            rs_files.sort();
            for rs_file in rs_files {
                if is_test_only_path(&rs_file) {
                    continue;
                }
                let rel = rs_file
                    .strip_prefix(&root)
                    .map_err(|e| format!("strip_prefix: {e}"))?
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel == "rust/crates/ou-config/src/lib.rs" {
                    continue;
                }
                let text = fs::read_to_string(&rs_file)
                    .map_err(|e| format!("read {}: {e}", rs_file.display()))?;
                let hits = find_process_env_calls(&text);
                let allowed = baseline.get(&rel).copied().unwrap_or(0);
                if hits.len() > allowed {
                    let lines: Vec<String> = hits.iter().map(|n| format!("L{n}")).collect();
                    failures.push(format!(
                        "{rel}: found {} `from_process_env(` call(s) ({}), baseline allows {allowed}; pass `&EnvSource` down from startup instead (#21824)",
                        hits.len(),
                        lines.join(", ")
                    ));
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "New production `EnvSource::from_process_env()` call(s) found:\n  {}",
        failures.join("\n  ")
    );
    Ok(())
}
