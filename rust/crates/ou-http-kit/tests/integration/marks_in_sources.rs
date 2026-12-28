//! A search over the sources of the server's crates, for what only some of its files may hold.

use std::error::Error;
use std::path::{Path, PathBuf};

use crate::app_clients_trust_process_roots::rust_files;

/// The first line of the file `text` that holds one of `marks`.
pub(crate) fn line_of(marks: &[&str], text: &str) -> Option<usize> {
    let is_in = |code: &str| marks.iter().any(|mark| code.contains(mark));
    if !is_in(text) {
        return None;
    }
    let mut before = "";
    for (at, line) in text.lines().enumerate() {
        // A file ends with its tests, which reach servers of their own.
        if before.trim() == "#[cfg(test)]" && line.contains("mod ") && line.ends_with('{') {
            return None;
        }
        // What a comment says is not code.
        if is_in(line.split("//").next().unwrap_or_default()) {
            return Some(at + 1);
        }
        before = line;
    }
    None
}

/// Whether a file under `src` holds nothing but tests.
fn is_a_test(file: &Path) -> bool {
    file.components().any(|part| {
        let name = part.as_os_str().to_string_lossy();
        matches!(name.as_ref(), "tests" | "tests.rs") || name.ends_with("_tests.rs")
    })
}

/// Fails for each file that holds one of `marks` and is not in `allowed`, which says of every
/// file why it may, and for each that is listed and holds none. The crates `left_out` are not
/// searched. `advice` is what to do about a file that is not listed.
pub(crate) fn check_all_are_listed(
    marks: &[&str],
    left_out: &[&str],
    allowed: &[(&str, &str)],
    advice: &str,
) -> Result<(), Box<dyn Error>> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    for top in ["crates", "bins", "../ee/Rust"] {
        let top = workspace.join(top);
        // The Enterprise crates are not in every checkout.
        if !top.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(top)? {
            let entry = entry?;
            let src = entry.path().join("src");
            let is_left_out = left_out.iter().any(|name| entry.file_name() == *name);
            if is_left_out || !src.is_dir() {
                continue;
            }
            let mut files: Vec<PathBuf> = Vec::new();
            rust_files(&src, &mut files)?;
            for file in files {
                let place = file.strip_prefix(&workspace)?;
                if is_a_test(place) {
                    continue;
                }
                if let Some(line) = line_of(marks, &std::fs::read_to_string(&file)?) {
                    found.push((place.to_string_lossy().replace('\\', "/"), line));
                }
            }
        }
    }
    found.sort();
    let is_allowed = |place: &str| allowed.iter().any(|(allowed, _)| *allowed == place);
    let unlisted: Vec<String> = found
        .iter()
        .filter(|(place, _)| !is_allowed(place))
        .map(|(place, line)| format!("{place}:{line}"))
        .collect();
    assert!(unlisted.is_empty(), "{unlisted:?}: {advice}");
    let gone: Vec<&str> = allowed
        .iter()
        .map(|(allowed, _)| *allowed)
        .filter(|allowed| !found.iter().any(|(place, _)| place == allowed))
        .collect();
    assert!(gone.is_empty(), "listed for nothing: {gone:?}");
    Ok(())
}
