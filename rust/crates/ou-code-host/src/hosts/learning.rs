//! What a merged or closed pull request on GitLab, Forgejo or Gitea is read for, to learn from
//! it (Node's `GitLabApi` and `ForgejoApi` lesson reads): its commits, the files people changed
//! after OneUptime AI's last commit, and its comments - in the shapes GitHub's are read in
//! ([`crate::github::app::pull_request_lessons`]).

use serde_json::Value;

use super::forgejo::{repository_path, ForgejoApi, FORGEJO_PAGE_SIZE};
use super::gitlab::{project_path, GitLabApi, GITLAB_PAGE_SIZE};
use super::http::CodeHostHttpError;
use super::types::{is_commit_sha, read_string, CodeHostChangedFile};
use crate::github::app::pull_request_lessons::{
    LearningComment, LearningCommit, LearningFile, MAX_LEARNING_COMMENTS, MAX_LEARNING_FILES,
};

/// The first line of a commit's message, trimmed.
fn first_line(message: &str) -> String {
    message
        .split('\n')
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// A changed file with its patch, as a lesson reads it.
fn learning_file(file: CodeHostChangedFile) -> LearningFile {
    LearningFile {
        path: file.filename,
        status: file.status,
        previous_path: file.previous_filename,
        additions: i64::try_from(file.additions).unwrap_or(0),
        deletions: i64::try_from(file.deletions).unwrap_or(0),
        patch: file.patch,
    }
}

/// A merge request's commits as GitLab answers them, oldest first (`listMergeRequestCommits`):
/// GitLab lists them newest first.
pub fn read_gitlab_commits(answer: Option<&Value>) -> Vec<LearningCommit> {
    let mut commits: Vec<LearningCommit> = answer
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter(|entry| entry.is_object())
                .filter_map(|entry| {
                    let sha = read_string(entry.get("id"));
                    if !is_commit_sha(&sha) {
                        return None;
                    }
                    let message = Some(read_string(entry.get("message")))
                        .filter(|message| !message.is_empty())
                        .unwrap_or_else(|| read_string(entry.get("title")));
                    Some(LearningCommit {
                        sha,
                        message: first_line(&message),
                        author_login: None,
                        author_name: Some(
                            non_empty(read_string(entry.get("author_name")))
                                .unwrap_or_else(|| "unknown".to_string()),
                        ),
                        author_email: non_empty(read_string(entry.get("author_email"))),
                        is_bot: false,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    commits.reverse();
    commits
}

/// A merge request's non-system notes (`listMergeRequestNotes`), oldest first, at most `limit`.
pub fn read_gitlab_notes(answer: Option<&Value>, limit: usize) -> Vec<LearningComment> {
    let mut notes: Vec<LearningComment> = answer
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter(|entry| {
                    entry.is_object() && entry.get("system") != Some(&Value::Bool(true))
                })
                .filter_map(|entry| {
                    let body = read_string(entry.get("body")).trim().to_string();
                    if body.is_empty() {
                        return None;
                    }
                    let author = entry.get("author");
                    let position = entry
                        .get("position")
                        .filter(|position| position.is_object());
                    let file_path = non_empty(read_string(
                        position
                            .and_then(|position| position.get("new_path"))
                            .filter(|path| path.as_str().is_some_and(|path| !path.is_empty()))
                            .or_else(|| position.and_then(|position| position.get("old_path"))),
                    ));
                    Some(LearningComment {
                        body,
                        author_login: read_string(author.and_then(|author| author.get("username"))),
                        is_bot: author.and_then(|author| author.get("bot"))
                            == Some(&Value::Bool(true)),
                        file_path,
                        review_state: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    notes.reverse();
    notes.truncate(limit);
    notes
}

/// A pull request's commits as Forgejo and Gitea answer them (`listPullRequestCommits`).
pub fn read_forgejo_commits(answer: Option<&Value>) -> Vec<LearningCommit> {
    answer
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter(|entry| entry.is_object())
                .filter_map(|entry| {
                    let sha = read_string(entry.get("sha"));
                    if !is_commit_sha(&sha) {
                        return None;
                    }
                    let commit = entry.get("commit");
                    let author = commit.and_then(|commit| commit.get("author"));
                    let login = read_string(entry.get("author").and_then(|user| user.get("login")));
                    Some(LearningCommit {
                        sha,
                        message: first_line(&read_string(
                            commit.and_then(|commit| commit.get("message")),
                        )),
                        author_name: Some(
                            non_empty(read_string(author.and_then(|author| author.get("name"))))
                                .or_else(|| non_empty(login.clone()))
                                .unwrap_or_else(|| "unknown".to_string()),
                        ),
                        author_email: non_empty(read_string(
                            author.and_then(|author| author.get("email")),
                        )),
                        is_bot: false,
                        author_login: non_empty(login),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A pull request's review summaries and conversation comments as Forgejo and Gitea answer them
/// (`listPullRequestComments`): the reviews first, at most `limit` in all.
pub fn read_forgejo_comments(
    reviews: Option<&Value>,
    issue_comments: Option<&Value>,
    limit: usize,
) -> Vec<LearningComment> {
    let read = |entries: Option<&Value>, is_review: bool| -> Vec<LearningComment> {
        entries
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter(|entry| entry.is_object())
                    .filter_map(|entry| {
                        let body = read_string(entry.get("body")).trim().to_string();
                        if body.is_empty() {
                            return None;
                        }
                        let user = entry.get("user");
                        Some(LearningComment {
                            body,
                            author_login: read_string(user.and_then(|user| user.get("login"))),
                            is_bot: user
                                .and_then(|user| user.get("is_bot"))
                                .is_some_and(|is_bot| is_bot.as_bool() == Some(true)),
                            file_path: None,
                            review_state: is_review
                                .then(|| read_string(entry.get("state")))
                                .and_then(non_empty),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut comments = read(reviews, true);
    comments.extend(read(issue_comments, false));
    comments.truncate(limit);
    comments
}

impl GitLabApi {
    /// A merge request's commits, oldest first (`listMergeRequestCommits`).
    pub async fn list_merge_request_commits(
        &self,
        project: &str,
        iid: i64,
    ) -> Result<Vec<LearningCommit>, CodeHostHttpError> {
        let answer = self
            .client()
            .get_json(
                &format!("{}/merge_requests/{iid}/commits", project_path(project)),
                vec![
                    ("per_page", Some(GITLAB_PAGE_SIZE.into())),
                    ("page", Some(1i64.into())),
                ],
            )
            .await?;
        Ok(read_gitlab_commits(answer.json.as_ref()))
    }

    /// The files changed from `base` to `head`, with their diffs (`compareCommitsWithPatches`).
    pub async fn compare_commits_with_patches(
        &self,
        project: &str,
        base: &str,
        head: &str,
    ) -> Result<Vec<LearningFile>, CodeHostHttpError> {
        let compare = self.read_compare(project, base, head).await?;
        Ok(compare
            .get("diffs")
            .and_then(Value::as_array)
            .map(|diffs| {
                diffs
                    .iter()
                    .filter_map(super::changed_files::read_gitlab_diff)
                    .take(MAX_LEARNING_FILES)
                    .map(learning_file)
                    .collect()
            })
            .unwrap_or_default())
    }

    /// One commit's files, with their diffs (`getCommitFilesWithPatches`).
    pub async fn commit_files_with_patches(
        &self,
        project: &str,
        sha: &str,
    ) -> Result<Vec<LearningFile>, CodeHostHttpError> {
        let answer = self
            .client()
            .get_json(
                &format!(
                    "{}/repository/commits/{}/diff",
                    project_path(project),
                    crate::js::encode_uri_component(sha)
                ),
                vec![
                    ("per_page", Some(GITLAB_PAGE_SIZE.into())),
                    ("page", Some(1i64.into())),
                ],
            )
            .await?;
        Ok(answer
            .json
            .as_ref()
            .and_then(Value::as_array)
            .map(|diffs| {
                diffs
                    .iter()
                    .filter_map(super::changed_files::read_gitlab_diff)
                    .take(MAX_LEARNING_FILES)
                    .map(learning_file)
                    .collect()
            })
            .unwrap_or_default())
    }

    /// A merge request's non-system notes - review and discussion comments
    /// (`listMergeRequestNotes`).
    pub async fn list_merge_request_notes(
        &self,
        project: &str,
        iid: i64,
    ) -> Result<Vec<LearningComment>, CodeHostHttpError> {
        let limit = MAX_LEARNING_COMMENTS.clamp(1, 100);
        let answer = self
            .client()
            .get_json(
                &format!("{}/merge_requests/{iid}/notes", project_path(project)),
                vec![
                    ("sort", Some("desc".into())),
                    ("order_by", Some("created_at".into())),
                    ("per_page", Some(i64::try_from(limit).unwrap_or(50).into())),
                ],
            )
            .await?;
        Ok(read_gitlab_notes(answer.json.as_ref(), limit))
    }
}

impl ForgejoApi {
    /// A pull request's commits (`listPullRequestCommits`).
    pub async fn list_pull_request_commits(
        &self,
        owner: &str,
        name: &str,
        number: i64,
    ) -> Result<Vec<LearningCommit>, CodeHostHttpError> {
        let answer = self
            .client()
            .get_json(
                &format!("{}/pulls/{number}/commits", repository_path(owner, name)),
                vec![
                    ("limit", Some(FORGEJO_PAGE_SIZE.into())),
                    ("page", Some(1i64.into())),
                ],
            )
            .await?;
        Ok(read_forgejo_commits(answer.json.as_ref()))
    }

    /// A pull request's review summaries and conversation comments (`listPullRequestComments`):
    /// a list that cannot be read is none.
    pub async fn list_pull_request_comments(
        &self,
        owner: &str,
        name: &str,
        number: i64,
    ) -> Vec<LearningComment> {
        let limit = MAX_LEARNING_COMMENTS.clamp(1, 100);
        let path = repository_path(owner, name);
        let query = || vec![("limit", Some(i64::try_from(limit).unwrap_or(50).into()))];
        let (reviews_path, comments_path) = (
            format!("{path}/pulls/{number}/reviews"),
            format!("{path}/issues/{number}/comments"),
        );
        let (reviews, comments) = tokio::join!(
            self.client().get_json(&reviews_path, query()),
            self.client().get_json(&comments_path, query()),
        );
        read_forgejo_comments(
            reviews.ok().and_then(|answer| answer.json).as_ref(),
            comments.ok().and_then(|answer| answer.json).as_ref(),
            limit,
        )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn gitlabs_commits_are_read_oldest_first_and_its_system_notes_left_out() {
        let commits = read_gitlab_commits(Some(&json!([
            { "id": SHA_B, "title": "Second", "author_name": "Ada", "author_email": "ada@example.com" },
            { "id": "not-a-sha", "message": "skipped" },
            { "id": SHA_A, "message": "First line\nmore", "author_name": "" }
        ])));
        assert_eq!(
            commits
                .iter()
                .map(|commit| commit.sha.as_str())
                .collect::<Vec<_>>(),
            [SHA_A, SHA_B]
        );
        assert_eq!(commits[0].message, "First line");
        assert_eq!(commits[0].author_name.as_deref(), Some("unknown"));
        assert_eq!(commits[1].author_email.as_deref(), Some("ada@example.com"));

        let notes = read_gitlab_notes(
            Some(&json!([
                { "body": "Newest", "author": { "username": "eve" }, "position": { "new_path": "src/a.ts" } },
                { "body": "assigned to @ada", "system": true },
                { "body": "  ", "author": { "username": "ada" } },
                { "body": "Oldest", "author": { "username": "bot", "bot": true } }
            ])),
            50,
        );
        assert_eq!(
            notes
                .iter()
                .map(|note| note.body.as_str())
                .collect::<Vec<_>>(),
            ["Oldest", "Newest"]
        );
        assert!(notes[0].is_bot);
        assert_eq!(notes[1].file_path.as_deref(), Some("src/a.ts"));
    }

    #[test]
    fn forgejos_commits_and_comments_are_read_as_githubs_are() {
        let commits = read_forgejo_commits(Some(&json!([{
            "sha": SHA_A,
            "commit": { "message": "Fix\nbody", "author": { "name": "Ada", "email": "ada@example.com" } },
            "author": { "login": "ada" }
        }])));
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].author_login.as_deref(), Some("ada"));
        assert_eq!(commits[0].message, "Fix");
        let comments = read_forgejo_comments(
            Some(
                &json!([{ "body": "Please rename it", "state": "REQUEST_CHANGES", "user": { "login": "eve" } }]),
            ),
            Some(
                &json!([{ "body": "Thanks", "user": { "login": "bot", "is_bot": true } }, { "body": "" }]),
            ),
            50,
        );
        assert_eq!(comments.len(), 2);
        assert_eq!(comments[0].review_state.as_deref(), Some("REQUEST_CHANGES"));
        assert!(comments[1].is_bot && comments[1].review_state.is_none());
    }
}
