//! What a production review reads and writes on GitLab, Forgejo and Gitea beyond what a
//! command on a pull request needs (Node's `GitLabApi` and `ForgejoApi`): whether the
//! repository is public, the open pull requests that changed since a time, a commit status on
//! a pull request's head, and suggested changes on their lines - a GitLab diff discussion each,
//! one Forgejo or Gitea review of them all.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};

use super::forgejo::{read_pull_request, repository_path, ForgejoApi, FORGEJO_PAGE_SIZE};
use super::gitlab::{project_path, read_merge_request, GitLabApi, GITLAB_PAGE_SIZE};
use super::http::{CodeHostHttpError, CodeHostHttpErrorKind};
use super::types::{
    read_id, read_string, CodeHostDiffRefs, CodeHostLineComment, CodeHostPullRequestDetails,
    CodeHostServerInfo,
};

/// The Forgejo version from which a ```suggestion block of a review comment is applied
/// (`FORGEJO_SUGGESTIONS_VERSION`).
pub const FORGEJO_SUGGESTIONS_VERSION: u32 = 18;

/// The note type GitLab gives a note placed on a line of the diff (`DIFF_NOTE_TYPE`).
const DIFF_NOTE_TYPE: &str = "DiffNote";

/// The longest name and description a commit status takes.
const MAX_STATUS_TEXT_LENGTH: usize = 255;

/// A discussion GitLab started (`GitLabDiscussion`): its id, and whether its first note is a
/// diff note - one placed on its line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitLabDiscussion {
    pub discussion_id: String,
    pub is_on_its_line: bool,
}

/// `text.slice(0, max)`: the first `max` UTF-16 code units, never splitting a character.
fn slice_utf16(text: &str, max: usize) -> String {
    let mut taken = 0;
    for (index, character) in text.char_indices() {
        taken += character.len_utf16();
        if taken > max {
            return text[..index].to_string();
        }
    }
    text.to_string()
}

/// A time as JavaScript's `toISOString` writes it.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A discussion as GitLab answers it (`readDiscussion`).
pub fn read_discussion(raw: Option<&Value>) -> Result<GitLabDiscussion, CodeHostHttpError> {
    let discussion = raw.and_then(Value::as_object);
    let discussion_id = read_id(discussion.and_then(|discussion| discussion.get("id")));
    if discussion_id.is_empty() {
        return Err(CodeHostHttpError::new(
            CodeHostHttpErrorKind::BadResponse,
            "GitLab did not answer the discussion it started as its API does.",
        ));
    }
    let first = discussion
        .and_then(|discussion| discussion.get("notes"))
        .and_then(Value::as_array)
        .and_then(|notes| notes.first())
        .filter(|note| note.is_object());
    Ok(GitLabDiscussion {
        discussion_id,
        is_on_its_line: read_string(first.and_then(|note| note.get("type"))) == DIFF_NOTE_TYPE
            && first
                .and_then(|note| note.get("position"))
                .is_some_and(|position| !position.is_null() && position != &Value::Bool(false)),
    })
}

/// Whether anyone on the internet can read a GitLab project, as GitLab answers it: a public
/// one is, a private or an internal one is not, anything else cannot be told.
pub fn read_gitlab_visibility(project: Option<&Value>) -> Option<bool> {
    match read_string(project.and_then(|project| project.get("visibility")))
        .to_lowercase()
        .as_str()
    {
        "public" => Some(true),
        "private" | "internal" => Some(false),
        _ => None,
    }
}

/// Whether anyone on the internet can read a Forgejo or Gitea repository, as the server
/// answers it: one that is not private, not internal and whose owner is public is; none when
/// it does not say.
pub fn read_forgejo_visibility(repository: Option<&Value>) -> Option<bool> {
    let repository = repository.and_then(Value::as_object)?;
    let is_private = repository.get("private").and_then(Value::as_bool)?;
    if is_private || repository.get("internal") == Some(&Value::Bool(true)) {
        return Some(false);
    }
    let owner_visibility = read_string(
        repository
            .get("owner")
            .and_then(|owner| owner.get("visibility")),
    )
    .to_lowercase();
    // An organization only its members, or signed-in users, see, makes it no public one.
    Some(owner_visibility != "private" && owner_visibility != "limited")
}

/// Whether a Forgejo applies a ```suggestion block of a review comment (`appliesSuggestions`):
/// Forgejo from version 18. Gitea draws one as code, and so does an older Forgejo.
pub fn applies_suggestions(info: &CodeHostServerInfo) -> bool {
    if info.product.as_deref() != Some("Forgejo") {
        return false;
    }
    let Some(version) = info.version.as_deref() else {
        return false;
    };
    let version = version.trim();
    let version = version.strip_prefix('v').unwrap_or(version);
    let Some((major, _)) = version.split_once('.') else {
        return false;
    };
    if major.is_empty() || major.len() > 4 || !major.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    major
        .parse::<u32>()
        .is_ok_and(|major| major >= FORGEJO_SUGGESTIONS_VERSION)
}

impl GitLabApi {
    /// Whether anyone on the internet can read the project (`isProjectPublic`): none when
    /// GitLab could not say - which a caller deciding what to post reads as public. Asked
    /// every time it matters, never kept.
    pub async fn is_project_public(&self, project: &str) -> Option<bool> {
        let answer = self
            .client()
            .get_json(&project_path(project), Vec::new())
            .await
            .ok()?;
        read_gitlab_visibility(answer.json.as_ref())
    }

    /// The project's open merge requests that changed after `updated_after`, the least
    /// recently changed first, as many as `limit` (`listUpdatedMergeRequests`): what the
    /// production review poll reads.
    pub async fn list_updated_merge_requests(
        &self,
        project: &str,
        updated_after: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<CodeHostPullRequestDetails>, CodeHostHttpError> {
        let answer = self
            .client()
            .get_json(
                &format!("{}/merge_requests", project_path(project)),
                vec![
                    ("state", Some("opened".into())),
                    ("updated_after", Some(iso(updated_after).into())),
                    ("order_by", Some("updated_at".into())),
                    ("sort", Some("asc".into())),
                    ("per_page", Some(limit.clamp(1, GITLAB_PAGE_SIZE).into())),
                    ("page", Some(1i64.into())),
                ],
            )
            .await?;
        Ok(answer
            .json
            .as_ref()
            .and_then(Value::as_array)
            .map(|entries| entries.iter().filter_map(read_merge_request).collect())
            .unwrap_or_default())
    }

    /// A commit's status, as an external check of its pipeline (`setCommitStatus`): a
    /// production review's, on a merge request's head. Written again for the same name, it
    /// replaces it.
    pub async fn set_commit_status(
        &self,
        project: &str,
        sha: &str,
        is_failure: bool,
        name: &str,
        description: &str,
        target_url: &str,
    ) -> Result<(), CodeHostHttpError> {
        self.client()
            .post_json(
                &format!(
                    "{}/statuses/{}",
                    project_path(project),
                    crate::js::encode_uri_component(sha)
                ),
                &json!({
                    "state": if is_failure { "failed" } else { "success" },
                    "name": slice_utf16(name, MAX_STATUS_TEXT_LENGTH),
                    "description": slice_utf16(description, MAX_STATUS_TEXT_LENGTH),
                    "target_url": target_url,
                }),
            )
            .await
            .map(|_| ())
    }

    /// A thread on one line a merge request adds (`createMergeRequestDiffDiscussion`): a
    /// production review's suggested change, which GitLab draws on that line. Its position names
    /// the version of the diff the line is of and the line in the file as it is after the
    /// change; GitLab refuses a position on no line of that diff (400).
    pub async fn create_merge_request_diff_discussion(
        &self,
        project: &str,
        iid: i64,
        body: &str,
        diff_refs: &CodeHostDiffRefs,
        comment: &CodeHostLineComment,
    ) -> Result<GitLabDiscussion, CodeHostHttpError> {
        let answer = self
            .client()
            .post_json(
                &format!("{}/merge_requests/{iid}/discussions", project_path(project)),
                &json!({
                    "body": body,
                    "position": {
                        "position_type": "text",
                        "base_sha": diff_refs.base_sha,
                        "start_sha": diff_refs.start_sha,
                        "head_sha": diff_refs.head_sha,
                        "old_path": comment
                            .old_path
                            .as_deref()
                            .filter(|path| !path.is_empty())
                            .unwrap_or(&comment.path),
                        "new_path": comment.path,
                        "new_line": comment.line,
                    },
                }),
            )
            .await?;
        read_discussion(answer.json.as_ref())
    }
}

impl ForgejoApi {
    /// Whether anyone on the internet can read the repository (`isRepositoryPublic`): none
    /// when the server could not say - which a caller deciding what to post reads as public.
    pub async fn is_repository_public(&self, owner: &str, name: &str) -> Option<bool> {
        let answer = self
            .client()
            .get_json(&repository_path(owner, name), Vec::new())
            .await
            .ok()?;
        read_forgejo_visibility(answer.json.as_ref())
    }

    /// The repository's open pull requests that changed after `updated_after`, the most
    /// recently changed first, as far as `max_pages` pages (`listUpdatedPullRequests`). The
    /// server lists them by when they changed but takes no time to start from, so the read
    /// stops at the first that changed before it.
    pub async fn list_updated_pull_requests(
        &self,
        owner: &str,
        name: &str,
        updated_after: DateTime<Utc>,
        max_pages: i64,
    ) -> Result<Vec<CodeHostPullRequestDetails>, CodeHostHttpError> {
        let mut pull_requests = Vec::new();
        for page in 1..=max_pages.max(1) {
            let answer = self
                .client()
                .get_json(
                    &format!("{}/pulls", repository_path(owner, name)),
                    vec![
                        ("state", Some("open".into())),
                        ("sort", Some("recentupdate".into())),
                        ("page", Some(page.into())),
                        ("limit", Some(FORGEJO_PAGE_SIZE.into())),
                    ],
                )
                .await?;
            let entries = answer
                .json
                .as_ref()
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for entry in &entries {
                let Some(details) = read_pull_request(entry) else {
                    continue;
                };
                let changed_before = DateTime::parse_from_rfc3339(&details.updated_at)
                    .is_ok_and(|at| at.with_timezone(&Utc) <= updated_after);
                if changed_before {
                    return Ok(pull_requests);
                }
                pull_requests.push(details);
            }
            if i64::try_from(entries.len()).unwrap_or(i64::MAX) < FORGEJO_PAGE_SIZE {
                break;
            }
        }
        Ok(pull_requests)
    }

    /// A commit's status (`setCommitStatus`): a production review's, on a pull request's head,
    /// which a branch's required status checks read. Written again for the same context, it
    /// replaces it.
    #[allow(clippy::too_many_arguments)]
    pub async fn set_commit_status(
        &self,
        owner: &str,
        name: &str,
        sha: &str,
        is_failure: bool,
        context: &str,
        description: &str,
        target_url: &str,
    ) -> Result<(), CodeHostHttpError> {
        self.client()
            .post_json(
                &format!(
                    "{}/statuses/{}",
                    repository_path(owner, name),
                    crate::js::encode_uri_component(sha)
                ),
                &json!({
                    "state": if is_failure { "failure" } else { "success" },
                    "context": slice_utf16(context, MAX_STATUS_TEXT_LENGTH),
                    "description": slice_utf16(description, MAX_STATUS_TEXT_LENGTH),
                    "target_url": target_url,
                }),
            )
            .await
            .map(|_| ())
    }

    /// One review of a pull request whose comments are each on a line it adds
    /// (`createPullRequestReview`): a comment only, never an approval or a request for
    /// changes, pinned to the head it was reviewed at. The server takes it whole or refuses
    /// it. Answers the review's id.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_pull_request_review(
        &self,
        owner: &str,
        name: &str,
        number: i64,
        commit_id: &str,
        body: &str,
        comments: &[CodeHostLineComment],
    ) -> Result<i64, CodeHostHttpError> {
        let answer = self
            .client()
            .post_json(
                &format!("{}/pulls/{number}/reviews", repository_path(owner, name)),
                &json!({
                    "body": body,
                    "commit_id": commit_id,
                    "event": "COMMENT",
                    "comments": comments
                        .iter()
                        .map(|comment| json!({
                            "path": comment.path,
                            "body": comment.body,
                            "new_position": comment.line,
                            "old_position": 0,
                        }))
                        .collect::<Vec<_>>(),
                }),
            )
            .await?;
        answer
            .json
            .as_ref()
            .and_then(|review| review.get("id"))
            .and_then(Value::as_i64)
            .filter(|id| *id > 0)
            .ok_or_else(|| {
                CodeHostHttpError::new(
                    CodeHostHttpErrorKind::BadResponse,
                    "The server did not answer the review it wrote as its API does.",
                )
            })
    }
}

#[cfg(test)]
mod tests;
