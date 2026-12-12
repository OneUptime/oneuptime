//! In-memory generated file trees: written out to a directory by `oneuptime generate`, or
//! compared byte for byte with what a directory holds by `oneuptime generate --check`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::Path;
use thiserror::Error;

/// A filesystem operation on generated output that failed.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("could not {action} {path}: {message}")]
pub struct FilesError {
    /// What was being done (`read`, `write`, `create the directory`, ...).
    pub action: &'static str,
    /// The path it was done to.
    pub path: String,
    /// The operating system's reason.
    pub message: String,
}

/// Wraps an I/O error from `action` on `path` (for `map_err`).
fn io_error<'a>(
    action: &'static str,
    path: &'a Path,
) -> impl FnOnce(std::io::Error) -> FilesError + 'a {
    move |error| FilesError {
        action,
        path: path.display().to_string(),
        message: error.to_string(),
    }
}

/// How a directory's committed output differs from what the generator writes now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Staleness {
    /// The generator writes this file, and the directory does not have it.
    Missing(String),
    /// The directory's copy of this file is not what the generator writes.
    Differs(String),
    /// The generator no longer writes this file, in a directory it owns entirely.
    Unexpected(String),
}

impl Staleness {
    /// The path (relative to the output directory, `/`-separated) the difference is in.
    pub fn path(&self) -> &str {
        match self {
            Self::Missing(path) | Self::Differs(path) | Self::Unexpected(path) => path,
        }
    }
}

impl fmt::Display for Staleness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(path) => write!(f, "{path} is missing"),
            Self::Differs(path) => write!(f, "{path} differs from what the generator writes"),
            Self::Unexpected(path) => write!(f, "{path} is no longer generated"),
        }
    }
}

/// What `GeneratedFiles::write_to` changed on disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteSummary {
    /// Files written because they were missing or different.
    pub written: usize,
    /// Files already identical, left untouched.
    pub unchanged: usize,
    /// Files removed from owned directories because the generator no longer writes them.
    pub removed: usize,
}

/// A deterministic file tree: relative `/`-separated paths, in sorted order, to their bytes.
///
/// Directories marked owned (`own_directory`) belong to the generator entirely: a file in one
/// that the tree does not hold is stale, so `check_against` reports it and `write_to` deletes it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GeneratedFiles {
    files: BTreeMap<String, Vec<u8>>,
    owned_directories: BTreeSet<String>,
}

impl GeneratedFiles {
    /// An empty tree.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds (or replaces) the file at `path`.
    pub fn insert(&mut self, path: impl Into<String>, contents: impl Into<Vec<u8>>) {
        self.files.insert(path.into(), contents.into());
    }

    /// Marks `directory` (relative, `/`-separated) as written by the generator alone.
    pub fn own_directory(&mut self, directory: impl Into<String>) {
        self.owned_directories.insert(directory.into());
    }

    /// Every file, by relative path.
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }

    /// The directories the generator owns entirely.
    pub fn owned_directories(&self) -> &BTreeSet<String> {
        &self.owned_directories
    }

    /// The contents of the file at `path`, if the tree has one.
    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    /// The contents of the file at `path` as UTF-8 text, if the tree has one and it is text.
    pub fn get_text(&self, path: &str) -> Option<&str> {
        self.get(path)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
    }

    /// How many files the tree holds.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether the tree holds no file.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Adds every file of `other` under `prefix` (`""` for the same place), and its owned
    /// directories with it.
    pub fn extend_under(&mut self, prefix: &str, other: GeneratedFiles) {
        for (path, contents) in other.files {
            self.files.insert(join_relative(prefix, &path), contents);
        }
        for directory in other.owned_directories {
            self.owned_directories
                .insert(join_relative(prefix, &directory));
        }
    }

    /// The first way, in path order, in which `root` differs from this tree: a file missing or
    /// different, or a file in an owned directory that the tree does not have. `None` when
    /// `root` holds exactly this output.
    pub fn check_against(&self, root: &Path) -> Result<Option<Staleness>, FilesError> {
        let mut on_disk: BTreeSet<String> = BTreeSet::new();
        for directory in &self.owned_directories {
            list_files(&root.join(directory), directory, &mut on_disk)?;
        }
        let mut paths: BTreeSet<&str> = self.files.keys().map(String::as_str).collect();
        paths.extend(on_disk.iter().map(String::as_str));

        for path in paths {
            let Some(expected) = self.files.get(path) else {
                return Ok(Some(Staleness::Unexpected(path.to_string())));
            };
            let full = root.join(path);
            if !full.is_file() {
                return Ok(Some(Staleness::Missing(path.to_string())));
            }
            let actual = fs::read(&full).map_err(io_error("read", &full))?;
            if &actual != expected {
                return Ok(Some(Staleness::Differs(path.to_string())));
            }
        }
        Ok(None)
    }

    /// Writes the tree under `root`: files that are missing or differ are written, and files in
    /// owned directories that the tree does not have are removed.
    pub fn write_to(&self, root: &Path) -> Result<WriteSummary, FilesError> {
        let mut summary = WriteSummary::default();

        let mut on_disk: BTreeSet<String> = BTreeSet::new();
        for directory in &self.owned_directories {
            list_files(&root.join(directory), directory, &mut on_disk)?;
        }
        for stale in on_disk
            .iter()
            .filter(|path| !self.files.contains_key(*path))
        {
            let full = root.join(stale);
            fs::remove_file(&full).map_err(io_error("remove", &full))?;
            summary.removed += 1;
        }

        for (path, contents) in &self.files {
            let full = root.join(path);
            if fs::read(&full).is_ok_and(|actual| &actual == contents) {
                summary.unchanged += 1;
                continue;
            }
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).map_err(io_error("create the directory", parent))?;
            }
            fs::write(&full, contents).map_err(io_error("write", &full))?;
            summary.written += 1;
        }
        Ok(summary)
    }
}

fn join_relative(prefix: &str, path: &str) -> String {
    if prefix.is_empty() {
        path.to_string()
    } else {
        format!("{}/{path}", prefix.trim_end_matches('/'))
    }
}

/// Adds every file under `directory` (recursively) to `found`, as paths relative to the output
/// root (`relative` is `directory`'s own). A directory that does not exist holds nothing.
fn list_files(
    directory: &Path,
    relative: &str,
    found: &mut BTreeSet<String>,
) -> Result<(), FilesError> {
    if !directory.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(directory).map_err(io_error("list", directory))? {
        let entry = entry.map_err(io_error("list", directory))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let child_relative = join_relative(relative, &name);
        let path = entry.path();
        if path.is_dir() {
            list_files(&path, &child_relative, found)?;
        } else {
            found.insert(child_relative);
        }
    }
    Ok(())
}

/// Reads every file under `directory` into a tree, keyed by path relative to `directory`.
pub fn read_directory(directory: &Path) -> Result<GeneratedFiles, FilesError> {
    let mut found = BTreeSet::new();
    list_files(directory, "", &mut found)?;
    let mut files = GeneratedFiles::new();
    for path in found {
        let full = directory.join(&path);
        let contents = fs::read(&full).map_err(io_error("read", &full))?;
        files.insert(path, contents);
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn sample() -> GeneratedFiles {
        let mut files = GeneratedFiles::new();
        files.insert("a.txt", "alpha\n");
        files.insert("gen/one.ts", "one\n");
        files.insert("gen/nested/two.ts", "two\n");
        files.own_directory("gen");
        files
    }

    #[test]
    fn write_then_check_round_trips_and_names_the_first_difference() -> TestResult {
        let dir = tempdir()?;
        let files = sample();
        assert_eq!(files.len(), 3);
        assert!(!files.is_empty());
        assert_eq!(files.get_text("gen/one.ts"), Some("one\n"));
        assert_eq!(files.get("missing"), None);
        assert!(files.owned_directories().contains("gen"));

        // Nothing written yet: the first path in order is missing.
        assert_eq!(
            files.check_against(dir.path())?,
            Some(Staleness::Missing("a.txt".to_string()))
        );

        let first = files.write_to(dir.path())?;
        assert_eq!(
            first,
            WriteSummary {
                written: 3,
                unchanged: 0,
                removed: 0
            }
        );
        assert_eq!(files.check_against(dir.path())?, None);

        // Writing again changes nothing.
        let second = files.write_to(dir.path())?;
        assert_eq!(second.unchanged, 3);
        assert_eq!(second.written, 0);

        // A hand edit is named.
        fs::write(dir.path().join("gen/nested/two.ts"), "edited\n")?;
        let edited = files.check_against(dir.path())?;
        assert_eq!(
            edited,
            Some(Staleness::Differs("gen/nested/two.ts".to_string()))
        );
        assert_eq!(
            edited.as_ref().map(Staleness::path),
            Some("gen/nested/two.ts")
        );
        assert!(edited
            .map(|s| s.to_string())
            .is_some_and(|s| s.contains("differs")));

        // A file the generator no longer writes, in an owned directory, is stale and removed.
        fs::write(dir.path().join("gen/nested/two.ts"), "two\n")?;
        fs::write(dir.path().join("gen/old.ts"), "old\n")?;
        let unexpected = files.check_against(dir.path())?;
        assert_eq!(
            unexpected,
            Some(Staleness::Unexpected("gen/old.ts".to_string()))
        );
        assert!(unexpected
            .map(|s| s.to_string())
            .is_some_and(|s| s.contains("no longer generated")));
        let cleaned = files.write_to(dir.path())?;
        assert_eq!(cleaned.removed, 1);
        assert!(!dir.path().join("gen/old.ts").exists());

        // A file outside owned directories is never touched.
        fs::write(dir.path().join("other.txt"), "keep\n")?;
        assert_eq!(files.check_against(dir.path())?, None);
        files.write_to(dir.path())?;
        assert!(dir.path().join("other.txt").is_file());

        // A missing file's message says so.
        fs::remove_file(dir.path().join("a.txt"))?;
        assert!(files
            .check_against(dir.path())?
            .map(|s| s.to_string())
            .is_some_and(|s| s == "a.txt is missing"));
        Ok(())
    }

    #[test]
    fn extend_under_prefixes_paths_and_owned_directories() -> TestResult {
        let mut outer = GeneratedFiles::new();
        outer.extend_under("packages/SDK/", sample());
        outer.extend_under("", {
            let mut root = GeneratedFiles::new();
            root.insert("VERSION", "1\n");
            root
        });
        assert!(outer.get("packages/SDK/gen/one.ts").is_some());
        assert!(outer.get("VERSION").is_some());
        assert!(outer.owned_directories().contains("packages/SDK/gen"));

        let dir = tempdir()?;
        outer.write_to(dir.path())?;
        let read_back = read_directory(dir.path())?;
        assert_eq!(read_back.files(), outer.files());
        Ok(())
    }

    #[test]
    fn filesystem_failures_are_reported_with_the_path() -> TestResult {
        let dir = tempdir()?;
        // A file where the generator needs a directory.
        fs::write(dir.path().join("gen"), "not a directory\n")?;
        let mut files = GeneratedFiles::new();
        files.insert("gen/one.ts", "one\n");
        let err = files
            .write_to(dir.path())
            .err()
            .ok_or("expected an error")?;
        assert_eq!(err.action, "create the directory");
        assert!(err.to_string().contains("gen"));

        // A directory where the generator needs a file.
        let dir2 = tempdir()?;
        fs::create_dir_all(dir2.path().join("one.ts"))?;
        let mut single = GeneratedFiles::new();
        single.insert("one.ts", "one\n");
        let write_err = single
            .write_to(dir2.path())
            .err()
            .ok_or("expected an error")?;
        assert_eq!(write_err.action, "write");
        assert_eq!(
            single.check_against(dir2.path())?,
            Some(Staleness::Missing("one.ts".to_string()))
        );

        // A directory that does not exist holds nothing.
        assert!(read_directory(&dir.path().join("nothing-here"))?.is_empty());
        Ok(())
    }
}
