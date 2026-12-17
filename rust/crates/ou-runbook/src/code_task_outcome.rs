//! What a code task's turn ended with, as the Runner reports it with its final status
//! (Node's `CodeTaskOutcomeReport`, and `RepositoryManager.getLastCommitChanges`): the AI's
//! reply, the files the turn changed with their diff, the branch and pull request they went
//! to, and whether the AI asked the person something. OneUptime keeps it on the run and shows
//! it in the task's conversation.

use std::collections::HashMap;
use std::path::Path;

use serde::Serialize;

use crate::code_agent::CodeAgentError;
use crate::code_fix_git::show_last_commit;
use crate::governance::SecretRedactor;

/// The most files a report's diff names (`MAX_DIFF_FILES`).
pub const MAX_DIFF_FILES: usize = 100;

/// The longest diff of one file kept, in characters (`MAX_FILE_PATCH_LENGTH`).
pub const MAX_FILE_PATCH_LENGTH: usize = 20_000;

/// The longest diff of them all, in characters (`MAX_DIFF_LENGTH`).
pub const MAX_DIFF_LENGTH: usize = 200_000;

/// What a turn did to a file (`CodeTaskFileStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum CodeTaskFileStatus {
    /// It is new.
    Added,
    /// It changed.
    Modified,
    /// It is gone.
    Deleted,
    /// It moved.
    Renamed,
}

/// A file a turn changed, counted (`CodeTaskFileChange`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeTaskFileChange {
    /// Its path.
    pub path: String,
    /// Its path before it was renamed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_path: Option<String>,
    /// What happened to it.
    pub status: CodeTaskFileStatus,
    /// The lines added.
    pub additions: u64,
    /// The lines removed.
    pub deletions: u64,
}

/// A file a turn changed, with its diff (`CodeTaskFileDiff`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeTaskFileDiff {
    /// The change, counted.
    #[serde(flatten)]
    pub change: CodeTaskFileChange,
    /// Its hunks: none for a binary file, or past the report's whole diff.
    pub patch: Option<String>,
    /// Whether its hunks were cut.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_patch_truncated: bool,
}

/// The diff of a turn's commit (`CodeTaskChanges`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeTaskChanges {
    /// Its files, as far as they are reported.
    pub files: Vec<CodeTaskFileDiff>,
    /// Whether something of the commit was left out.
    pub is_truncated: bool,
    /// How many files the commit changed, reported or not.
    #[serde(skip)]
    pub file_count: usize,
}

impl CodeTaskChanges {
    /// Its files, counted.
    pub fn files_changed(&self) -> Vec<CodeTaskFileChange> {
        self.files.iter().map(|file| file.change.clone()).collect()
    }
}

/// What the turn ended with (`CodeTaskOutcomeReport`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeTaskOutcomeReport {
    /// The AI's reply.
    pub summary: String,
    /// Whether it asked the person something, and waits for the answer.
    pub needs_input: bool,
    /// The files it changed.
    pub files_changed: Vec<CodeTaskFileChange>,
    /// The branch they are on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    /// The pull request they went to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request_number: Option<i64>,
    /// Its page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request_url: Option<String>,
    /// Whether this turn opened it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_pull_request: Option<bool>,
    /// The files' diff.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changes: Option<CodeTaskChanges>,
}

/// One file of `git show --numstat -z` (`NumstatEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct NumstatEntry {
    path: String,
    previous_path: Option<String>,
    additions: u64,
    deletions: u64,
    is_binary: bool,
}

/// The files of `git show --numstat -z` (`parseNumstat`): the counts and the path, parted by
/// tabs and ended by a NUL; a renamed file leaves its path empty and names both after it.
fn parse_numstat(output: &str) -> Vec<NumstatEntry> {
    let mut entries = Vec::new();
    let mut fields = output.split('\0');
    while let Some(field) = fields.next() {
        let mut parts = field.trim_start_matches(['\r', '\n']).splitn(3, '\t');
        let (Some(added), Some(deleted), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (previous_path, path) = if path.is_empty() {
            let previous = fields.next().unwrap_or_default();
            (
                Some(previous.to_string()).filter(|path| !path.is_empty()),
                fields.next().unwrap_or_default().to_string(),
            )
        } else {
            (None, path.to_string())
        };
        if path.is_empty() {
            continue;
        }
        let is_binary = added == "-" || deleted == "-";
        let count = |text: &str| text.parse().unwrap_or(0);
        entries.push(NumstatEntry {
            path,
            previous_path,
            additions: if is_binary { 0 } else { count(added) },
            deletions: if is_binary { 0 } else { count(deleted) },
            is_binary,
        });
    }
    entries
}

/// What happened to each file of `git show --name-status -z` (`parseNameStatus`), by its path
/// now.
fn parse_name_status(output: &str) -> HashMap<String, CodeTaskFileStatus> {
    let mut statuses = HashMap::new();
    let mut fields = output.split('\0');
    while let Some(field) = fields.next() {
        let Some(letter) = field.trim_start_matches(['\r', '\n']).chars().next() else {
            continue;
        };
        let status = match letter {
            'R' => CodeTaskFileStatus::Renamed,
            'A' | 'C' => CodeTaskFileStatus::Added,
            'D' => CodeTaskFileStatus::Deleted,
            _ => CodeTaskFileStatus::Modified,
        };
        // A renamed or copied file names where it was, then where it is.
        if matches!(letter, 'R' | 'C') {
            let _ = fields.next();
        }
        if let Some(path) = fields.next().filter(|path| !path.is_empty()) {
            statuses.insert(path.to_string(), status);
        }
    }
    statuses
}

/// A patch without what comes before its first hunk (`hunksOf`).
fn hunks_of(patch: &str) -> &str {
    let hunks = if patch.starts_with("@@") {
        patch
    } else {
        patch
            .find("\n@@")
            .and_then(|at| patch.get(at + 1..))
            .unwrap_or_default()
    };
    hunks.trim_end_matches(['\r', '\n'])
}

/// What the last commit of `repo_path` changed (`getLastCommitChanges`): each file, counted,
/// with its diff as far as the report's limits go, every secret the Runner knows hidden. Never
/// fails: the change is pushed by the time it is read, and a report without its diff is better
/// than a turn that says it failed.
pub async fn last_commit_changes(repo_path: &Path, redactor: &SecretRedactor) -> CodeTaskChanges {
    match read_last_commit_changes(repo_path, redactor).await {
        Ok(changes) => changes,
        Err(error) => {
            tracing::error!("Error reading the last commit's changes: {error}");
            CodeTaskChanges::default()
        }
    }
}

async fn read_last_commit_changes(
    repo_path: &Path,
    redactor: &SecretRedactor,
) -> Result<CodeTaskChanges, CodeAgentError> {
    let entries = parse_numstat(
        &show_last_commit(repo_path, &["--numstat", "-z", "-M"], &[], redactor).await?,
    );
    let statuses = parse_name_status(
        &show_last_commit(repo_path, &["--name-status", "-z", "-M"], &[], redactor).await?,
    );
    let mut changes = CodeTaskChanges {
        files: Vec::new(),
        is_truncated: entries.len() > MAX_DIFF_FILES,
        file_count: entries.len(),
    };
    let mut budget = MAX_DIFF_LENGTH;
    for entry in entries.into_iter().take(MAX_DIFF_FILES) {
        let status =
            statuses
                .get(&entry.path)
                .copied()
                .unwrap_or(if entry.previous_path.is_some() {
                    CodeTaskFileStatus::Renamed
                } else {
                    CodeTaskFileStatus::Modified
                });
        let mut patch = None;
        let mut is_patch_truncated = false;
        if !entry.is_binary && budget > 0 {
            let paths: Vec<&str> = entry
                .previous_path
                .as_deref()
                .into_iter()
                .chain([entry.path.as_str()])
                .collect();
            let shown = show_last_commit(repo_path, &["-M"], &paths, redactor).await?;
            let mut hunks = redactor.redact(hunks_of(&shown), &[]);
            let allowed = MAX_FILE_PATCH_LENGTH.min(budget);
            if let Some((cut_at, _)) = hunks.char_indices().nth(allowed) {
                hunks.truncate(cut_at);
                is_patch_truncated = true;
                changes.is_truncated = true;
            }
            budget = budget.saturating_sub(hunks.chars().count());
            patch = Some(hunks);
        } else if !entry.is_binary {
            changes.is_truncated = true;
        }
        changes.files.push(CodeTaskFileDiff {
            change: CodeTaskFileChange {
                path: entry.path,
                previous_path: entry.previous_path,
                status,
                additions: entry.additions,
                deletions: entry.deletions,
            },
            patch,
            is_patch_truncated,
        });
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn counts_are_read_field_by_field_whatever_a_file_is_named() {
        assert_eq!(
            parse_numstat("\n3\t1\tsrc/a b.ts\0-\t-\tlogo.png\0\u{31}0\t0\t\0old\tname\0--new\0"),
            vec![
                NumstatEntry {
                    path: "src/a b.ts".to_string(),
                    previous_path: None,
                    additions: 3,
                    deletions: 1,
                    is_binary: false,
                },
                NumstatEntry {
                    path: "logo.png".to_string(),
                    previous_path: None,
                    additions: 0,
                    deletions: 0,
                    is_binary: true,
                },
                NumstatEntry {
                    path: "--new".to_string(),
                    previous_path: Some("old\tname".to_string()),
                    additions: 10,
                    deletions: 0,
                    is_binary: false,
                },
            ]
        );
        assert!(parse_numstat("").is_empty());
    }

    #[test]
    fn a_files_status_is_kept_by_its_path_now() {
        let statuses = parse_name_status("\nM\0src/a.ts\0R100\0old.ts\0new.ts\0D\0gone.ts\0A\0b\0");
        assert_eq!(
            statuses.get("src/a.ts"),
            Some(&CodeTaskFileStatus::Modified)
        );
        assert_eq!(statuses.get("new.ts"), Some(&CodeTaskFileStatus::Renamed));
        assert_eq!(statuses.get("gone.ts"), Some(&CodeTaskFileStatus::Deleted));
        assert_eq!(statuses.get("b"), Some(&CodeTaskFileStatus::Added));
        assert_eq!(statuses.get("old.ts"), None);
    }

    #[test]
    fn a_patch_starts_at_its_first_hunk() {
        assert_eq!(
            hunks_of("diff --git a/a b/a\n--- a/a\n+++ b/a\n@@ -1 +1 @@\n-x\n+y\n"),
            "@@ -1 +1 @@\n-x\n+y"
        );
        assert_eq!(hunks_of("@@ -1 +1 @@\n"), "@@ -1 +1 @@");
        assert_eq!(hunks_of("Binary files differ"), "");
    }

    #[test]
    fn a_report_is_sent_as_the_server_reads_it() {
        let report = CodeTaskOutcomeReport {
            summary: "Done.".to_string(),
            files_changed: vec![CodeTaskFileChange {
                path: "a.ts".to_string(),
                previous_path: None,
                status: CodeTaskFileStatus::Added,
                additions: 2,
                deletions: 0,
            }],
            changes: Some(CodeTaskChanges {
                files: vec![CodeTaskFileDiff {
                    change: CodeTaskFileChange {
                        path: "a.ts".to_string(),
                        previous_path: None,
                        status: CodeTaskFileStatus::Added,
                        additions: 2,
                        deletions: 0,
                    },
                    patch: None,
                    is_patch_truncated: false,
                }],
                is_truncated: false,
                file_count: 1,
            }),
            ..CodeTaskOutcomeReport::default()
        };
        assert_eq!(
            json!(report),
            json!({
                "summary": "Done.",
                "needsInput": false,
                "filesChanged": [{ "path": "a.ts", "status": "Added", "additions": 2, "deletions": 0 }],
                "changes": {
                    "files": [{
                        "path": "a.ts", "status": "Added", "additions": 2, "deletions": 0,
                        "patch": null,
                    }],
                    "isTruncated": false,
                },
            })
        );
    }
}
