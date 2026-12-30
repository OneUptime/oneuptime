//! The files a change writes, as the branch it lands on has them now: read before its card is
//! shown, and again once it is approved (Node's `readCodeFileVersionsNow` and
//! `readCodeFileTextsNow`). A file that cannot be read says why, and never stops the others.

use std::time::Duration;

use ou_code_host::hosts::writes::{CodeHostFileBlob, CodeHostFileExpected, CodeHostFileWrite};
use tokio::time::{timeout_at, Instant};

use super::seen::{FileNow, Finding, Unseen, VersionFingerprints};
use super::values::{holds_placeholder, placeholders_written, restore};
use crate::code_task::writer::RepositoryWriter;

/// How long the code host has to say what it has of the files of one change.
const READ_TIME: Duration = Duration::from_secs(15);
const NOT_IN_TIME: &str = "The code host did not answer in time to check it.";
const NOT_READ: &str = "The code host could not be read.";
const NOTHING_SAID: &str = "The code host said nothing of it.";

/// When the reads that begin now end.
pub(super) fn deadline() -> Instant {
    Instant::now() + READ_TIME
}

/// The files of a change as the branch has them.
pub(super) struct FilesNow {
    /// Each file, in the change's order.
    pub(super) each: Vec<(String, FileNow)>,
    /// The version of each that could be read, as its host holds a commit to it.
    pub(super) versions: Vec<CodeHostFileExpected>,
}

/// Reads the version of each file on `branch_name`, until `deadline`.
pub(super) async fn read_versions(
    writer: &mut RepositoryWriter<'_>,
    branch_name: &str,
    file_paths: Vec<String>,
    fingerprints: &VersionFingerprints,
    deadline: Instant,
) -> FilesNow {
    let mut files = FilesNow {
        each: Vec::with_capacity(file_paths.len()),
        versions: Vec::with_capacity(file_paths.len()),
    };
    for file_path in file_paths {
        let read = writer.file_blobs(branch_name, std::slice::from_ref(&file_path));
        let unreadable = |why: &str| FileNow::Unreadable(why.to_string());
        let now = match timeout_at(deadline, read).await.map(|mut read| read.pop()) {
            Err(_) => unreadable(NOT_IN_TIME),
            Ok(None) => unreadable(NOTHING_SAID),
            Ok(Some(CodeHostFileBlob::Unreadable { failure, .. })) if failure.is_empty() => {
                unreadable(NOT_READ)
            }
            Ok(Some(CodeHostFileBlob::Unreadable { failure, .. })) => FileNow::Unreadable(failure),
            Ok(Some(CodeHostFileBlob::Found {
                blob_sha,
                last_commit_id,
                ..
            })) => {
                let now = blob_sha.as_deref().map_or(FileNow::Absent, |sha| {
                    FileNow::File(fingerprints.of_blob(sha))
                });
                files.versions.push(CodeHostFileExpected {
                    file_path: file_path.clone(),
                    blob_sha,
                    last_commit_id,
                });
                now
            }
        };
        files.each.push((file_path, now));
    }
    files
}

/// The files that would get a placeholder where a value was hidden from the model, once each
/// value that can be is written back from the file as the branch has it
/// (`findCodeFilesValuesHidden`). Only a file whose new text holds one is read.
pub(super) async fn find_values_hidden(
    writer: &mut RepositoryWriter<'_>,
    branch_name: &str,
    changes: &[CodeHostFileWrite],
    deadline: Instant,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for change in changes {
        if !holds_placeholder(&change.content) {
            continue;
        }
        let read = writer.file_content(branch_name, &change.file_path);
        let (written, branch_text_not_read) = match timeout_at(deadline, read).await {
            Ok(Ok(Some(file))) => (restore(&change.content, &file.content).left, false),
            // No file: it holds none itself.
            Ok(Ok(None)) => (placeholders_written(&change.content, ""), false),
            Ok(Err(_)) | Err(_) => (placeholders_written(&change.content, ""), true),
        };
        if !written.is_empty() {
            findings.push(Finding {
                file_path: change.file_path.clone(),
                unseen: Unseen::ValuesHidden {
                    placeholders_written: written,
                    branch_text_not_read,
                },
            });
        }
    }
    findings
}
