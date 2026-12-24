//! The server's own code, as the tests beside this one read it.

use std::error::Error;
use std::path::{Path, PathBuf};

/// The server's sources, each named from its crate on, without the files that hold tests alone.
pub(crate) fn server_files() -> Result<Vec<(String, PathBuf)>, Box<dyn Error>> {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()?;
    let mut files = Vec::new();
    for crates in ["rust/crates", "ee/Rust"].map(|crates| repository.join(crates)) {
        // Not every checkout has the Enterprise Edition's.
        let Ok(folders) = std::fs::read_dir(&crates) else {
            continue;
        };
        for folder in folders {
            let sources = folder?.path().join("src");
            let mut found = Vec::new();
            if sources.is_dir() {
                rust_files(&sources, &mut found)?;
            }
            for path in found {
                let file = path.strip_prefix(&crates)?.to_string_lossy().into_owned();
                files.push((file, path));
            }
        }
    }
    files.retain(|(file, _)| !is_of_tests(file));
    files.sort();
    Ok(files)
}

fn rust_files(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            rust_files(&path, found)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
    Ok(())
}

/// Whether a file, named from its crate on, holds tests alone.
fn is_of_tests(file: &str) -> bool {
    file.split('/').any(|part| {
        ["tests", "testing", "tests.rs", "testing.rs"].contains(&part)
            || part.ends_with("_tests.rs")
    })
}

/// The source without its test modules: `#[cfg(test)]`, `mod tests {`, and on to a `}` that
/// starts a line.
pub(crate) fn without_tests(source: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let mut kept: Vec<&str> = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let module = lines[at..].iter().position(|line| !line.starts_with("#["));
        let opens_tests = lines[at] == "#[cfg(test)]"
            && module.is_some_and(|after| {
                let line = lines[at + after];
                line.starts_with("mod ") && line.ends_with('{')
            });
        if opens_tests {
            let closes = lines[at..].iter().position(|line| *line == "}");
            at += closes.unwrap_or(lines.len()) + 1;
        } else {
            kept.push(lines[at]);
            at += 1;
        }
    }
    kept.join("\n")
}
