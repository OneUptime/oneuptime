//! The files a pull (or merge) request changes, each with its diff, as a fix's revision is
//! told of them (Node's `GitLabApi.listMergeRequestFiles` and
//! `ForgejoApi.listPullRequestFiles`).

use serde_json::Value;

use super::forgejo::{repository_path, ForgejoApi, FORGEJO_PAGE_SIZE};
use super::gitlab::{project_path, GitLabApi, GITLAB_PAGE_SIZE};
use super::http::{CodeHostHttpError, CodeHostHttpErrorKind};
use super::types::{js_number, read_string, CodeHostChangedFile, CodeHostChangedFiles};
use super::unified_diff::split_files;

/// `files` as far as `max_files`.
fn up_to(
    mut files: Vec<CodeHostChangedFile>,
    max_files: usize,
    is_cut: bool,
) -> CodeHostChangedFiles {
    let has_more = is_cut || files.len() > max_files;
    files.truncate(max_files);
    CodeHostChangedFiles { files, has_more }
}

fn entries(answer: Option<&Value>) -> &[Value] {
    answer.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// One file of a merge request, as GitLab's `/diffs` and `/changes` list it (`readDiff`).
pub(crate) fn read_gitlab_diff(entry: &Value) -> Option<CodeHostChangedFile> {
    let is_true = |key: &str| entry.get(key) == Some(&Value::Bool(true));
    let old_path = read_string(entry.get("old_path"));
    let new_path = read_string(entry.get("new_path"));
    let is_deleted = is_true("deleted_file");
    let is_new = is_true("new_file");
    let is_renamed = is_true("renamed_file") && !is_new && !is_deleted;
    let (first, second) = if is_deleted {
        (&old_path, &new_path)
    } else {
        (&new_path, &old_path)
    };
    let filename = [first, second]
        .into_iter()
        .find(|path| !path.is_empty())?
        .clone();
    let diff = read_string(entry.get("diff"));
    let count = |mark: char| {
        diff.split('\n')
            .filter(|line| line.starts_with(mark))
            .count()
    };
    let patch = diff.strip_suffix('\n').unwrap_or(&diff);
    Some(CodeHostChangedFile {
        filename,
        status: match (is_new, is_deleted, is_renamed) {
            (true, _, _) => "added",
            (_, true, _) => "removed",
            (_, _, true) => "renamed",
            _ => "modified",
        }
        .to_string(),
        additions: u64::try_from(count('+')).unwrap_or(u64::MAX),
        deletions: u64::try_from(count('-')).unwrap_or(u64::MAX),
        patch: (!patch.is_empty() && !is_true("too_large")).then(|| patch.to_string()),
        previous_filename: Some(old_path.clone())
            .filter(|old| is_renamed && !old.is_empty() && *old != new_path),
    })
}

impl GitLabApi {
    /// The files a merge request changes, each with its diff: GitLab's `/diffs`, a page at a
    /// time, as far as `max_files` - or, on a GitLab older than 15.7 that has none, its
    /// `/changes`. A file whose diff GitLab left out (too large, collapsed) has no patch.
    pub async fn merge_request_files(
        &self,
        project: &str,
        iid: i64,
        max_files: usize,
    ) -> Result<CodeHostChangedFiles, CodeHostHttpError> {
        let path = format!("{}/merge_requests/{iid}", project_path(project));
        let mut files: Vec<CodeHostChangedFile> = Vec::new();
        let mut page = 1i64;
        while files.len() < max_files {
            let answer = self
                .client()
                .get_json(
                    &format!("{path}/diffs"),
                    vec![
                        ("page", Some(page.into())),
                        ("per_page", Some(GITLAB_PAGE_SIZE.into())),
                    ],
                )
                .await;
            let answer = match answer {
                Err(error) if page == 1 && error.kind == CodeHostHttpErrorKind::NotFound => {
                    return self.merge_request_changes(&path, max_files).await;
                }
                answer => answer?,
            };
            let listed = entries(answer.json.as_ref());
            files.extend(listed.iter().filter_map(read_gitlab_diff));
            let is_last = answer
                .headers
                .get("x-next-page")
                .is_none_or(|next| next.trim().is_empty());
            if is_last || listed.is_empty() {
                return Ok(up_to(files, max_files, false));
            }
            page += 1;
        }
        Ok(up_to(files, max_files, true))
    }

    /// GitLab before 15.7: every file at once, under `changes`.
    async fn merge_request_changes(
        &self,
        path: &str,
        max_files: usize,
    ) -> Result<CodeHostChangedFiles, CodeHostHttpError> {
        let answer = self
            .client()
            .get_json(&format!("{path}/changes"), Vec::new())
            .await?;
        let body = answer.json.unwrap_or(Value::Null);
        let files = entries(body.get("changes"))
            .iter()
            .filter_map(read_gitlab_diff)
            .collect();
        let is_cut = body.get("overflow") == Some(&Value::Bool(true));
        Ok(up_to(files, max_files, is_cut))
    }
}

/// One file of Forgejo's file list: its name and what happened to it, and none of its lines.
fn read_forgejo_file(entry: &Value) -> Option<CodeHostChangedFile> {
    let filename = read_string(entry.get("filename"));
    if filename.is_empty() {
        return None;
    }
    let count = |key: &str| {
        js_number(entry.get(key))
            .filter(|count| count.is_finite() && *count > 0.0)
            .map_or(0, |count| count as u64)
    };
    Some(CodeHostChangedFile {
        previous_filename: Some(read_string(entry.get("previous_filename")))
            .filter(|previous| !previous.is_empty() && *previous != filename),
        status: match read_string(entry.get("status")).as_str() {
            "deleted" => "removed",
            "added" => "added",
            "renamed" => "renamed",
            _ => "modified",
        }
        .to_string(),
        additions: count("additions"),
        deletions: count("deletions"),
        patch: None,
        filename,
    })
}

impl ForgejoApi {
    /// The files a pull request changes, each with its diff, as far as `max_files`: the server
    /// gives the diff as one text, split here file by file. One it does not give - larger than
    /// its answers may be - is read as its file list alone: which files, and none of their
    /// lines.
    pub async fn pull_request_files(
        &self,
        owner: &str,
        name: &str,
        number: i64,
        max_files: usize,
    ) -> Result<CodeHostChangedFiles, CodeHostHttpError> {
        let path = format!("{}/pulls/{number}", repository_path(owner, name));
        match self.client().get_text(&format!("{path}.diff")).await {
            Ok(answer) => return Ok(split_files(&answer.text, max_files)),
            Err(error) if error.is_credential_refusal() => return Err(error),
            Err(_) => {}
        }
        let mut files: Vec<CodeHostChangedFile> = Vec::new();
        let mut page = 1i64;
        while files.len() < max_files {
            let answer = self
                .client()
                .get_json(
                    &format!("{path}/files"),
                    vec![
                        ("page", Some(page.into())),
                        ("limit", Some(FORGEJO_PAGE_SIZE.into())),
                    ],
                )
                .await?;
            let listed = entries(answer.json.as_ref());
            files.extend(listed.iter().filter_map(read_forgejo_file));
            if i64::try_from(listed.len()).unwrap_or(i64::MAX) < FORGEJO_PAGE_SIZE {
                return Ok(up_to(files, max_files, false));
            }
            page += 1;
        }
        Ok(up_to(files, max_files, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gitlabs_files_are_read_as_githubs_are() {
        let read = read_gitlab_diff(&json!({
            "old_path": "a.ts", "new_path": "b.ts", "renamed_file": true,
            "diff": "@@ -1 +1,2 @@\n-one\n+1\n+two\n",
        }));
        assert_eq!(
            read,
            Some(CodeHostChangedFile {
                filename: "b.ts".to_string(),
                previous_filename: Some("a.ts".to_string()),
                status: "renamed".to_string(),
                additions: 2,
                deletions: 1,
                patch: Some("@@ -1 +1,2 @@\n-one\n+1\n+two".to_string()),
            })
        );
        let deleted = read_gitlab_diff(
            &json!({ "old_path": "gone.ts", "new_path": "gone.ts", "deleted_file": true, "diff": "", "too_large": true }),
        );
        assert!(deleted.is_some_and(|file| file.status == "removed"
            && file.patch.is_none()
            && file.previous_filename.is_none()));
        assert_eq!(read_gitlab_diff(&json!({ "diff": "+x" })), None);
    }

    #[test]
    fn forgejos_file_list_names_the_files_without_their_lines() {
        let read = read_forgejo_file(&json!({
            "filename": "src/a.ts", "previous_filename": "src/a.ts", "status": "changed",
            "additions": 3, "deletions": 1,
        }));
        assert!(read.is_some_and(|file| file.status == "modified"
            && (file.additions, file.deletions) == (3, 1)
            && file.previous_filename.is_none()
            && file.patch.is_none()));
        let gone = read_forgejo_file(&json!({ "filename": "b", "status": "deleted" }));
        assert!(gone.is_some_and(|file| file.status == "removed"));
        assert_eq!(read_forgejo_file(&json!({ "status": "added" })), None);
    }
}
