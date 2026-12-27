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

/// The error for a symbolic link on the way to generated output: the generator never reads,
/// writes or removes anything through one, so it touches nothing outside its root.
fn through_link(link: &Path) -> FilesError {
    FilesError {
        action: "follow",
        path: link.display().to_string(),
        message: "it is a symbolic link, and generated output is never read or written through one"
            .to_string(),
    }
}

/// Fails when `relative` (a `/`-separated path below `root`), or a directory on the way to it,
/// is a symbolic link. A part that does not exist ends the walk: nothing below it exists either.
fn refuse_links(root: &Path, relative: &str) -> Result<(), FilesError> {
    let mut path = root.to_path_buf();
    for part in relative.split('/').filter(|part| !part.is_empty()) {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => return Err(through_link(&path)),
            Ok(_) => {}
            Err(_) => return Ok(()),
        }
    }
    Ok(())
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
    #[cfg(test)]
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }

    /// The directories the generator owns entirely.
    #[cfg(test)]
    pub fn owned_directories(&self) -> &BTreeSet<String> {
        &self.owned_directories
    }

    /// The contents of the file at `path`, if the tree has one.
    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    /// The contents of the file at `path` as UTF-8 text, if the tree has one and it is text.
    #[cfg(test)]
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
    /// `root` holds exactly this output. Nothing is read through a symbolic link below `root`:
    /// one in an owned directory is a file the generator does not write, and one where the
    /// generator writes a file, or on the way to it, fails the check.
    pub fn check_against(&self, root: &Path) -> Result<Option<Staleness>, FilesError> {
        let mut on_disk: BTreeSet<String> = BTreeSet::new();
        for directory in &self.owned_directories {
            list_files(root, directory, &mut on_disk)?;
        }
        let mut paths: BTreeSet<&str> = self.files.keys().map(String::as_str).collect();
        paths.extend(on_disk.iter().map(String::as_str));

        for path in paths {
            let Some(expected) = self.files.get(path) else {
                return Ok(Some(Staleness::Unexpected(path.to_string())));
            };
            refuse_links(root, path)?;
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
    /// owned directories that the tree does not have are removed. Nothing is written or removed
    /// through a symbolic link below `root`, so nothing outside it changes: a link in an owned
    /// directory is removed as the link it is, and one where a file is to be written, or on the
    /// way to it, fails the write before anything changes.
    pub fn write_to(&self, root: &Path) -> Result<WriteSummary, FilesError> {
        let mut summary = WriteSummary::default();

        let mut on_disk: BTreeSet<String> = BTreeSet::new();
        for directory in &self.owned_directories {
            list_files(root, directory, &mut on_disk)?;
        }
        for path in self.files.keys() {
            refuse_links(root, path)?;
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
            let parent = full.parent().unwrap_or(root);
            fs::create_dir_all(parent).map_err(io_error("create the directory", parent))?;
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

/// Adds every file under the directory `relative` (a `/`-separated path below `root`),
/// recursively, to `found`, as paths relative to `root`. A directory that does not exist holds
/// nothing. A symbolic link inside it is listed as a file and never followed; one on the way to
/// it fails.
fn list_files(root: &Path, relative: &str, found: &mut BTreeSet<String>) -> Result<(), FilesError> {
    refuse_links(root, relative)?;
    let directory = root.join(relative);
    if !directory.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(&directory).map_err(io_error("list", &directory))? {
        let entry = entry.map_err(io_error("list", &directory))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let child_relative = join_relative(relative, &name);
        // The entry's own type: a link to a directory is not one.
        let is_directory = entry
            .file_type()
            .map_err(io_error("list", &directory))?
            .is_dir();
        if is_directory {
            list_files(root, &child_relative, found)?;
        } else {
            found.insert(child_relative);
        }
    }
    Ok(())
}

/// Reads every file under `directory` into a tree, keyed by path relative to `directory`. A
/// symbolic link below it is refused rather than read.
pub fn read_directory(directory: &Path) -> Result<GeneratedFiles, FilesError> {
    let mut found = BTreeSet::new();
    list_files(directory, "", &mut found)?;
    let mut files = GeneratedFiles::new();
    for path in found {
        refuse_links(directory, &path)?;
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

    /// Whether `result` failed on the symbolic link at `link`.
    fn refused_at<T>(result: Result<T, FilesError>, link: &Path) -> bool {
        result.is_err_and(|e| {
            e.action == "follow"
                && e.path == link.display().to_string()
                && e.to_string().contains("is a symbolic link")
        })
    }

    #[cfg(unix)]
    #[test]
    fn nothing_outside_the_root_is_read_written_or_removed_through_a_symbolic_link() -> TestResult {
        use std::os::unix::fs::symlink;

        // What lies outside the output root.
        let outside = tempdir()?;
        let victim = outside.path().join("victim.txt");
        fs::write(&victim, "keep\n")?;

        // A link to a directory, inside an owned directory: a file the generator does not write,
        // removed as the link it is, its target's files never listed.
        let dir = tempdir()?;
        let files = sample();
        files.write_to(dir.path())?;
        symlink(outside.path(), dir.path().join("gen/evil"))?;
        assert_eq!(
            files.check_against(dir.path())?,
            Some(Staleness::Unexpected("gen/evil".to_string()))
        );
        assert_eq!(files.write_to(dir.path())?.removed, 1);
        assert!(fs::symlink_metadata(dir.path().join("gen/evil")).is_err());
        assert_eq!(fs::read_to_string(&victim)?, "keep\n");

        // A link where the generator writes a file: refused, before a stale file is removed.
        let link = dir.path().join("gen/one.ts");
        fs::remove_file(&link)?;
        symlink(&victim, &link)?;
        assert!(refused_at(files.check_against(dir.path()), &link));
        fs::write(dir.path().join("gen/old.ts"), "old\n")?;
        assert!(refused_at(files.write_to(dir.path()), &link));
        assert_eq!(fs::read_to_string(&victim)?, "keep\n");
        assert!(dir.path().join("gen/old.ts").is_file());

        // An owned directory that is a link: nothing under its target is listed or removed.
        let linked = tempdir()?;
        fs::write(outside.path().join("old.ts"), "old\n")?;
        let gen = linked.path().join("gen");
        symlink(outside.path(), &gen)?;
        assert!(refused_at(files.check_against(linked.path()), &gen));
        assert!(refused_at(files.write_to(linked.path()), &gen));
        assert!(outside.path().join("old.ts").is_file());

        // A link on the way to a file outside any owned directory: nothing is written there.
        let parent = tempdir()?;
        let sub = parent.path().join("sub");
        symlink(outside.path(), &sub)?;
        let mut nested = GeneratedFiles::new();
        nested.insert("sub/new.txt", "new\n");
        assert!(refused_at(nested.check_against(parent.path()), &sub));
        assert!(refused_at(nested.write_to(parent.path()), &sub));
        assert!(!outside.path().join("new.txt").exists());

        // Hand-written files are read only from the directory itself.
        let statics = tempdir()?;
        fs::write(statics.path().join("README.md"), "read me\n")?;
        let secret = statics.path().join("secret.txt");
        symlink(&victim, &secret)?;
        assert!(refused_at(read_directory(statics.path()), &secret));
        Ok(())
    }
}
