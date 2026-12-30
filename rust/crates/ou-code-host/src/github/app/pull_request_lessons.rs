//! What a merged or closed pull request of OneUptime AI's is read for, to learn from it (Node's
//! `GitHubCommits.listPullRequestCommits`, `compareWithPatches`, `getCommitFilesWithPatches`
//! and `listPullRequestReviewComments`, with the token `CodeRepositoryLessonStore` mints): its
//! commits, the files people changed after OneUptime AI's last commit with their diffs, and its
//! review comments.
//!
//! One token of the installation reads them: contents, pull requests, issues (the conversation's
//! comments) and metadata, read only - or, where the installation has not accepted the Issues
//! permission, the rest without the conversation.

use serde_json::{json, Map, Value};

use super::{encode, GitHubApp, GitHubAppError, Minted};

/// The most files of a comparison or a commit read (`MAX_FILES`).
pub const MAX_LEARNING_FILES: usize = 50;
/// The most review comments read (`listPullRequestReviewComments`' default).
pub const MAX_LEARNING_COMMENTS: usize = 50;

/// A token an installation's pull requests are read with to learn from them. Never printed.
pub struct PullRequestLearningToken {
    token: String,
}

impl std::fmt::Debug for PullRequestLearningToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PullRequestLearningToken")
    }
}

/// One commit of a pull request (`GitHubPullRequestCommit`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LearningCommit {
    /// Its SHA.
    pub sha: String,
    /// Its message's first line.
    pub message: String,
    /// Who wrote it, on GitHub.
    pub author_login: Option<String>,
    /// Their name, as git says.
    pub author_name: Option<String>,
    /// Their email, as git says.
    pub author_email: Option<String>,
    /// Whether GitHub says a bot wrote it.
    pub is_bot: bool,
}

/// One file a comparison or a commit changed, with its diff (`GitHubChangedFileWithPatch`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LearningFile {
    /// Its path.
    pub path: String,
    /// `added`, `modified`, `removed`, `renamed`...
    pub status: String,
    /// Its path before a rename.
    pub previous_path: Option<String>,
    /// Lines added.
    pub additions: i64,
    /// Lines removed.
    pub deletions: i64,
    /// Its unified diff, when GitHub gave it.
    pub patch: Option<String>,
}

/// One comment of a pull request: a review comment on a line, a review's summary, or one of
/// its conversation (`GitHubPullRequestComment`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LearningComment {
    /// What it says.
    pub body: String,
    /// Who wrote it.
    pub author_login: String,
    /// Whether GitHub says a bot wrote it.
    pub is_bot: bool,
    /// The file it is on, for one on a line.
    pub file_path: Option<String>,
    /// A review's state: `CHANGES_REQUESTED`...
    pub review_state: Option<String>,
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn number(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// Whether a user GitHub answered is a bot: its type, or its login's `[bot]`.
fn is_bot_user(user: &Value) -> bool {
    text(user, "type") == "Bot" || text(user, "login").to_lowercase().ends_with("[bot]")
}

/// A pull request's commits as GitHub answered them (`parsePullRequestCommits`).
pub fn read_learning_commits(answer: &Value) -> Vec<LearningCommit> {
    answer
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter(|entry| entry.is_object())
                .map(|entry| {
                    let commit = entry.get("commit").cloned().unwrap_or(Value::Null);
                    let author = commit.get("author").cloned().unwrap_or(Value::Null);
                    let user = entry.get("author").cloned().unwrap_or(Value::Null);
                    let login = text(&user, "login");
                    LearningCommit {
                        sha: text(entry, "sha"),
                        message: text(&commit, "message")
                            .split('\n')
                            .next()
                            .unwrap_or_default()
                            .trim()
                            .to_string(),
                        author_name: non_empty(text(&author, "name"))
                            .or_else(|| non_empty(login.clone()))
                            .or_else(|| Some("unknown".to_string())),
                        author_email: non_empty(text(&author, "email")),
                        is_bot: text(&user, "type") == "Bot"
                            || login.to_lowercase().ends_with("[bot]"),
                        author_login: non_empty(login),
                    }
                })
                .filter(|commit| !commit.sha.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// The files of a comparison or a commit, with their diffs (`parseFilesWithPatches`), at most
/// [`MAX_LEARNING_FILES`].
pub fn read_learning_files(files: Option<&Value>) -> Vec<LearningFile> {
    files
        .and_then(Value::as_array)
        .map(|files| {
            files
                .iter()
                .filter(|file| file.is_object())
                .map(|file| LearningFile {
                    path: text(file, "filename"),
                    status: text(file, "status"),
                    previous_path: non_empty(text(file, "previous_filename")),
                    additions: number(file, "additions"),
                    deletions: number(file, "deletions"),
                    patch: non_empty(text(file, "patch")),
                })
                .filter(|file| !file.path.is_empty())
                .take(MAX_LEARNING_FILES)
                .collect()
        })
        .unwrap_or_default()
}

impl GitHubApp {
    /// The token an installation's pull requests are read with to learn from them: contents,
    /// pull requests, issues and metadata - or, where that is refused, without issues - read
    /// only. None when the installation gives neither.
    pub async fn pull_request_learning_token(
        &self,
        installation_id: &str,
    ) -> Option<PullRequestLearningToken> {
        let permissions = |with_issues: bool| {
            let mut map = Map::new();
            map.insert("contents".to_string(), json!("read"));
            map.insert("pull_requests".to_string(), json!("read"));
            if with_issues {
                map.insert("issues".to_string(), json!("read"));
            }
            map.insert("metadata".to_string(), json!("read"));
            json!({ "permissions": Value::Object(map) })
        };
        for with_issues in [true, false] {
            if let Ok(Minted::Token(minted)) =
                self.mint(installation_id, &permissions(with_issues)).await
            {
                return Some(PullRequestLearningToken {
                    token: minted.token,
                });
            }
        }
        None
    }

    /// What GitHub answered for `path` of the repository, read with `token`.
    async fn read_for_learning(
        &self,
        token: &PullRequestLearningToken,
        organization_name: &str,
        repository_name: &str,
        path: &str,
    ) -> Result<Value, GitHubAppError> {
        let url = format!(
            "{}/repos/{}/{}{path}",
            self.api_base,
            encode(organization_name),
            encode(repository_name)
        );
        let doing = format!(
            "OneUptime read a pull request of {organization_name}/{repository_name} to learn from it, and"
        );
        let answer = self
            .send(self.http()?.get(url).bearer_auth(&token.token), &doing)
            .await?;
        if !answer.is_success() {
            return Err(GitHubAppError::Failed(format!(
                "GitHub did not answer {path} of {organization_name}/{repository_name}. {}",
                answer.describe()
            )));
        }
        Ok(answer.body)
    }

    /// The commits of pull request `number`, oldest first, up to 100
    /// (`listPullRequestCommits`).
    pub async fn pull_request_commits(
        &self,
        token: &PullRequestLearningToken,
        organization_name: &str,
        repository_name: &str,
        number: i64,
    ) -> Result<Vec<LearningCommit>, GitHubAppError> {
        let answer = self
            .read_for_learning(
                token,
                organization_name,
                repository_name,
                &format!("/pulls/{number}/commits?per_page=100"),
            )
            .await?;
        Ok(read_learning_commits(&answer))
    }

    /// The files changed from `base` to `head`, with their diffs (`compareWithPatches`).
    pub async fn compare_with_patches(
        &self,
        token: &PullRequestLearningToken,
        organization_name: &str,
        repository_name: &str,
        base: &str,
        head: &str,
    ) -> Result<Vec<LearningFile>, GitHubAppError> {
        let answer = self
            .read_for_learning(
                token,
                organization_name,
                repository_name,
                &format!("/compare/{}...{}", encode(base), encode(head)),
            )
            .await?;
        Ok(read_learning_files(answer.get("files")))
    }

    /// The files commit `sha` changed, with their diffs (`getCommitFilesWithPatches`).
    pub async fn commit_files_with_patches(
        &self,
        token: &PullRequestLearningToken,
        organization_name: &str,
        repository_name: &str,
        sha: &str,
    ) -> Result<Vec<LearningFile>, GitHubAppError> {
        let answer = self
            .read_for_learning(
                token,
                organization_name,
                repository_name,
                &format!("/commits/{}", encode(sha)),
            )
            .await?;
        Ok(read_learning_files(answer.get("files")))
    }

    /// The recent comments of pull request `number` (`listPullRequestReviewComments`): those on
    /// its lines, its reviews' summaries, and its conversation's, oldest first. Each is read on
    /// its own: one GitHub refuses (no Issues permission) leaves the others.
    pub async fn pull_request_review_comments(
        &self,
        token: &PullRequestLearningToken,
        organization_name: &str,
        repository_name: &str,
        number: i64,
    ) -> Vec<LearningComment> {
        let limit = MAX_LEARNING_COMMENTS;
        let read = |path: String| async move {
            self.read_for_learning(token, organization_name, repository_name, &path)
                .await
                .ok()
                .and_then(|answer| answer.as_array().cloned())
                .unwrap_or_default()
        };
        let inline = read(format!("/pulls/{number}/comments?per_page={limit}")).await;
        let reviews = read(format!("/pulls/{number}/reviews?per_page={limit}")).await;
        let conversation = read(format!(
            "/issues/{number}/comments?sort=created&direction=desc&per_page={}",
            limit.min(30)
        ))
        .await;
        let mut comments = Vec::new();
        let user_of = |entry: &Value| entry.get("user").cloned().unwrap_or(Value::Null);
        for entry in inline.iter().filter(|entry| entry.is_object()) {
            let body = text(entry, "body").trim().to_string();
            if body.is_empty() {
                continue;
            }
            let user = user_of(entry);
            comments.push(LearningComment {
                body,
                author_login: text(&user, "login"),
                is_bot: is_bot_user(&user),
                file_path: non_empty(text(entry, "path")),
                review_state: None,
            });
        }
        for entry in reviews.iter().filter(|entry| entry.is_object()) {
            let body = text(entry, "body").trim().to_string();
            if body.is_empty() {
                continue;
            }
            let user = user_of(entry);
            comments.push(LearningComment {
                body,
                author_login: text(&user, "login"),
                is_bot: is_bot_user(&user),
                file_path: None,
                review_state: non_empty(text(entry, "state")),
            });
        }
        // Asked newest first, so the newest are read: told oldest first.
        for entry in conversation.iter().rev().filter(|entry| entry.is_object()) {
            let body = text(entry, "body").trim().to_string();
            if body.is_empty() {
                continue;
            }
            let user = user_of(entry);
            comments.push(LearningComment {
                body,
                author_login: text(&user, "login"),
                is_bot: is_bot_user(&user),
                file_path: None,
                review_state: None,
            });
        }
        comments.truncate(limit);
        comments
    }
}
