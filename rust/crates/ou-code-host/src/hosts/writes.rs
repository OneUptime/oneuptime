//! What OneUptime writes to a repository without cloning it - a branch, one commit of whole
//! files, and a pull (or merge) request - the same whichever host it is on (Node's
//! `CodeHostTypes`' writer shapes and `CodeHostFilesMovedError`).
//!
//! A commit is held to the files as they were read (issue #6331): each host makes it only
//! while every file it is held to is still as read, and refuses it otherwise, writing nothing -
//! GitLab by the last commit that changed each file, Forgejo and Gitea by each file's blob,
//! GitHub by the tree the commit is built on and a fast-forward-only move of its branch.

/// A branch, as its host has it (`CodeHostBranch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostBranch {
    /// Its name.
    pub name: String,
    /// The commit it points at.
    pub head_sha: String,
    /// Whether the host protects it.
    pub is_protected: bool,
}

/// A file's text at a ref, with its version where the host says it (`CodeHostFileContent`'s
/// `content` and `blobSha`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostFileContent {
    /// The text.
    pub content: String,
    /// The file's git blob SHA: the version read.
    pub blob_sha: Option<String>,
}

/// A file's version, as its host names it (`CodeHostFileVersion`): its git blob SHA, and on
/// GitLab the last commit that changed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostFileVersion {
    /// The file's git blob SHA.
    pub blob_sha: String,
    /// The last commit that changed it, where the host says (GitLab).
    pub last_commit_id: Option<String>,
}

/// What a commit made at a path now would find there (`CodeHostFileBlob`): the version of the
/// file, none where there is no file - or why it could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeHostFileBlob {
    /// Read: the file's blob SHA and, on GitLab, the last commit that changed it; no blob
    /// where there is no file.
    Found {
        file_path: String,
        blob_sha: Option<String>,
        last_commit_id: Option<String>,
    },
    /// Not read, in the words the host's API gave.
    Unreadable { file_path: String, failure: String },
}

/// A file written whole (`CodeHostFileWrite`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostFileWrite {
    /// Where.
    pub file_path: String,
    /// All of its text.
    pub content: String,
}

/// A file a commit is held to: as it was read (`CodeHostFileExpected`) - its blob SHA, none
/// where there was no file, and on GitLab the last commit that changed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostFileExpected {
    /// Where.
    pub file_path: String,
    /// Its blob SHA as read; none where there was no file.
    pub blob_sha: Option<String>,
    /// The last commit that changed it as read, where the host says (GitLab).
    pub last_commit_id: Option<String>,
}

/// A commit OneUptime made (`CodeHostCommitMade`): its SHA, and its page on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostCommitMade {
    /// Its SHA.
    pub commit_sha: String,
    /// Where a person reads it.
    pub html_url: String,
}

/// How a refusal of a commit held to its files begins (`CodeHostFilesMovedError`): the files
/// changed after they were read.
pub const FILES_MOVED_MESSAGE: &str = "The files changed after they were read";

/// The words of a commit refused because files it was held to changed since they were read
/// (`CodeHostFilesMovedError`'s message): the reason, and the files when the host says which.
pub fn files_moved_message(file_paths: &[String], reason: &str) -> String {
    if file_paths.is_empty() {
        format!("{FILES_MOVED_MESSAGE}: {reason}")
    } else {
        format!(
            "{FILES_MOVED_MESSAGE}: {reason} Files: {}.",
            file_paths.join(", ")
        )
    }
}

/// The expectation of `file_path` in `expected`, when the commit is held to it.
pub fn expected_of<'a>(
    expected: &'a [CodeHostFileExpected],
    file_path: &str,
) -> Option<&'a CodeHostFileExpected> {
    expected
        .iter()
        .find(|candidate| candidate.file_path == file_path)
}

#[cfg(test)]
mod host_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_commit_names_the_files_that_moved_when_the_host_says_which() {
        assert_eq!(
            files_moved_message(
                &["src/a.ts".to_string(), "src/b.ts".to_string()],
                "GitLab refused the commit."
            ),
            "The files changed after they were read: GitLab refused the commit. Files: src/a.ts, src/b.ts."
        );
        assert_eq!(
            files_moved_message(&[], "GitHub did not move the branch."),
            "The files changed after they were read: GitHub did not move the branch."
        );
    }

    #[test]
    fn a_file_is_held_only_where_the_commit_names_it() {
        let held = [CodeHostFileExpected {
            file_path: "src/a.ts".to_string(),
            blob_sha: Some("b1".to_string()),
            last_commit_id: None,
        }];
        assert_eq!(
            expected_of(&held, "src/a.ts").and_then(|held| held.blob_sha.as_deref()),
            Some("b1")
        );
        assert_eq!(expected_of(&held, "src/b.ts"), None);
    }
}
