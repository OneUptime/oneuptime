//! An issue or pull request as the OneUptime GitHub App reads it (Node's `GitHubConversation`
//! reads): its details, a pull request's changed files, and the newest comments of either.
//! Everything is read with one installation token for the one repository, which can read
//! its issues and pull requests and nothing else.

use serde_json::Value;

use super::{encode, GitHubApp, GitHubAppError};

/// The permissions of the token a conversation is read with: the repository's issues and
/// pull requests, and its metadata, which GitHub requires of every installation token.
pub const CONVERSATION_READ_PERMISSIONS: &[(&str, &str)] = &[
    ("issues", "read"),
    ("pull_requests", "read"),
    ("metadata", "read"),
];

/// The most changed files one page of GitHub's answer holds.
pub(crate) const FILES_PER_PAGE: usize = 100;

/// The repository a conversation is in.
#[derive(Debug, Clone, Copy)]
pub struct ConversationRepository<'a> {
    /// The installation of the App the repository is reached through.
    pub installation_id: &'a str,
    /// The account the repository is in.
    pub organization_name: &'a str,
    /// The repository's name.
    pub repository_name: &'a str,
}

/// An issue (`GitHubIssueDetails`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueDetails {
    /// Its number.
    pub number: i64,
    /// Its title.
    pub title: String,
    /// What it says.
    pub body: String,
    /// `open` or `closed`.
    pub state: String,
    /// Where it is read.
    pub html_url: String,
    /// Who opened it.
    pub author_login: String,
    /// Its labels' names.
    pub labels: Vec<String>,
    /// Whether it is a pull request: GitHub answers `/issues/{n}` for both.
    pub is_pull_request: bool,
}

/// A pull request (`GitHubPullRequestDetails`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestDetails {
    /// Its number.
    pub number: i64,
    /// Its title.
    pub title: String,
    /// What it says.
    pub body: String,
    /// `open` or `closed`.
    pub state: String,
    /// Where it is read.
    pub html_url: String,
    /// Who opened it.
    pub author_login: String,
    /// The branch it is from.
    pub head_ref_name: String,
    /// That branch's newest commit.
    pub head_sha: String,
    /// The branch it is to be merged into.
    pub base_ref_name: String,
    /// `owner/repo` of the branch it is from: another repository for a fork's.
    pub head_repository_full_name: Option<String>,
    /// Whether it is a draft.
    pub is_draft: bool,
    /// Whether it was merged.
    pub is_merged: bool,
    /// How many files it changes.
    pub changed_files_count: i64,
    /// The lines it adds.
    pub additions: i64,
    /// The lines it removes.
    pub deletions: i64,
    /// Its labels' names.
    pub labels: Vec<String>,
}

/// A file a pull request changes (`GitHubPullRequestFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestFile {
    /// Its path.
    pub filename: String,
    /// Its path before the pull request renamed it, when it did.
    pub previous_filename: Option<String>,
    /// `added`, `modified`, `removed`, `renamed`...
    pub status: String,
    /// The lines it adds.
    pub additions: i64,
    /// The lines it removes.
    pub deletions: i64,
    /// Its diff: none for a binary file, or one GitHub declined to send.
    pub patch: Option<String>,
}

/// A comment on an issue or pull request (`GitHubIssueComment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueComment {
    /// GitHub's id of it.
    pub comment_id: i64,
    /// Where it is read.
    pub html_url: String,
    /// What it says.
    pub body: String,
    /// Who wrote it.
    pub author_login: String,
    /// Whether an app wrote it: the App's own replies must not loop.
    pub is_bot: bool,
    /// When.
    pub created_at: String,
}

impl PullRequestDetails {
    /// Whether its branch is in another repository than `organization_name/repository_name`
    /// (`isFromFork`): a fork is not one the App is installed on, so nothing can be pushed to
    /// that branch. A deleted fork, which GitHub answers no repository for, is one too.
    pub fn is_from_fork(&self, organization_name: &str, repository_name: &str) -> bool {
        self.head_repository_full_name
            .as_deref()
            .is_none_or(|full_name| {
                full_name.to_lowercase()
                    != format!("{organization_name}/{repository_name}").to_lowercase()
            })
    }
}

/// What a GitHub user may do in a repository (`GitHubRepositoryPermission`), least to most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepositoryPermission {
    /// Nothing: not a collaborator, or GitHub could not say.
    None,
    /// Read.
    Read,
    /// Triage.
    Triage,
    /// Write.
    Write,
    /// Maintain.
    Maintain,
    /// Admin.
    Admin,
}

impl RepositoryPermission {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "none" => Some(Self::None),
            "read" => Some(Self::Read),
            "triage" => Some(Self::Triage),
            "write" => Some(Self::Write),
            "maintain" => Some(Self::Maintain),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    /// Its name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Read => "read",
            Self::Triage => "triage",
            Self::Write => "write",
            Self::Maintain => "maintain",
            Self::Admin => "admin",
        }
    }

    /// GitHub's answer for a collaborator, read: `role_name` carries the real role, where
    /// `permission` reads "maintain" as "write" and "triage" as "read".
    pub fn read(answer: &Value) -> Self {
        let permission = Some(text(answer, "permission").to_lowercase())
            .filter(|permission| !permission.is_empty())
            .unwrap_or_else(|| "none".to_string());
        let role_name = Some(text(answer, "role_name").to_lowercase())
            .filter(|role| !role.is_empty())
            .unwrap_or_else(|| permission.clone());
        Self::from_name(&role_name)
            .or_else(|| Self::from_name(&permission))
            .unwrap_or(Self::None)
    }

    /// Whether it may command the App (`canCommandApp`): write, maintain and admin may.
    pub fn can_command_app(self) -> bool {
        matches!(self, Self::Write | Self::Maintain | Self::Admin)
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn whole(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn login(value: &Value) -> String {
    value
        .get("user")
        .and_then(|user| user.get("login"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The names of `labels` (`toLabelNames`): a label is a name, or an object with one.
fn label_names(labels: Option<&Value>) -> Vec<String> {
    labels
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| match label {
                    Value::String(name) => Some(name.clone()),
                    other => other
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                })
                .filter(|name| !name.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Whether `login` is an app's (`isBotLogin`).
pub fn is_bot_login(login: &str) -> bool {
    login.to_lowercase().ends_with("[bot]")
}

/// An issue as GitHub answered it.
pub fn read_issue(issue: &Value, number: i64) -> IssueDetails {
    IssueDetails {
        number: issue
            .get("number")
            .and_then(Value::as_i64)
            .filter(|n| *n != 0)
            .unwrap_or(number),
        title: text(issue, "title"),
        body: text(issue, "body"),
        state: Some(text(issue, "state"))
            .filter(|state| !state.is_empty())
            .unwrap_or_else(|| "open".to_string()),
        html_url: text(issue, "html_url"),
        author_login: login(issue),
        labels: label_names(issue.get("labels")),
        is_pull_request: issue
            .get("pull_request")
            .is_some_and(|value| !value.is_null()),
    }
}

/// A pull request as GitHub answered it.
pub fn read_pull_request(pull_request: &Value, number: i64) -> PullRequestDetails {
    let head = pull_request.get("head").cloned().unwrap_or(Value::Null);
    let base = pull_request.get("base").cloned().unwrap_or(Value::Null);
    PullRequestDetails {
        number: pull_request
            .get("number")
            .and_then(Value::as_i64)
            .filter(|n| *n != 0)
            .unwrap_or(number),
        title: text(pull_request, "title"),
        body: text(pull_request, "body"),
        state: Some(text(pull_request, "state"))
            .filter(|state| !state.is_empty())
            .unwrap_or_else(|| "open".to_string()),
        html_url: text(pull_request, "html_url"),
        author_login: login(pull_request),
        head_ref_name: text(&head, "ref"),
        head_sha: text(&head, "sha"),
        base_ref_name: text(&base, "ref"),
        head_repository_full_name: head
            .get("repo")
            .and_then(|repo| repo.get("full_name"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_string),
        is_draft: pull_request.get("draft") == Some(&Value::Bool(true)),
        is_merged: pull_request
            .get("merged_at")
            .is_some_and(|merged| merged.as_str().is_some_and(|at| !at.is_empty())),
        changed_files_count: whole(pull_request, "changed_files"),
        additions: whole(pull_request, "additions"),
        deletions: whole(pull_request, "deletions"),
        labels: label_names(pull_request.get("labels")),
    }
}

/// A changed file as GitHub answered it.
pub fn read_pull_request_file(file: &Value) -> PullRequestFile {
    let optional = |key: &str| {
        file.get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    PullRequestFile {
        filename: text(file, "filename"),
        previous_filename: optional("previous_filename"),
        status: text(file, "status"),
        additions: whole(file, "additions"),
        deletions: whole(file, "deletions"),
        patch: optional("patch"),
    }
}

/// A comment as GitHub answered it (`toIssueComment`).
pub fn read_issue_comment(comment: &Value) -> IssueComment {
    let author_login = login(comment);
    let is_bot = comment
        .get("user")
        .and_then(|user| user.get("type"))
        .and_then(Value::as_str)
        == Some("Bot")
        || is_bot_login(&author_login);
    IssueComment {
        comment_id: whole(comment, "id"),
        html_url: text(comment, "html_url"),
        body: text(comment, "body"),
        author_login,
        is_bot,
        created_at: text(comment, "created_at"),
    }
}

/// A conversation's reader: the App, with a token for its one repository.
pub struct ConversationReader<'a> {
    app: &'a GitHubApp,
    token: String,
    repository_url: String,
    repository_name: String,
}

/// The token is a credential: only the repository is printed.
impl std::fmt::Debug for ConversationReader<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationReader")
            .field("repository", &self.repository_name)
            .finish_non_exhaustive()
    }
}

impl GitHubApp {
    /// A reader of the issues and pull requests of `repository`, with a token that can read
    /// them and nothing else.
    pub async fn conversation_reader<'a>(
        &'a self,
        repository: ConversationRepository<'_>,
    ) -> Result<ConversationReader<'a>, GitHubAppError> {
        let token = self
            .repository_token(
                repository.installation_id,
                repository.organization_name,
                repository.repository_name,
                CONVERSATION_READ_PERMISSIONS,
            )
            .await?;
        Ok(ConversationReader {
            app: self,
            token,
            repository_url: format!(
                "{}/repos/{}/{}",
                self.api_base,
                encode(repository.organization_name),
                encode(repository.repository_name)
            ),
            repository_name: format!(
                "{}/{}",
                repository.organization_name, repository.repository_name
            ),
        })
    }
}

impl ConversationReader<'_> {
    /// What GitHub answered for `path` of the repository, or what it said when it refused.
    async fn get(&self, path: &str, what: &str) -> Result<Value, GitHubAppError> {
        let doing = format!(
            "OneUptime asked GitHub for {what} of {}, and",
            self.repository_name
        );
        let answer = self
            .app
            .send(
                self.app
                    .http()?
                    .get(format!("{}{path}", self.repository_url))
                    .bearer_auth(&self.token),
                &doing,
            )
            .await?;
        if !answer.is_success() {
            return Err(GitHubAppError::Failed(format!(
                "GitHub did not answer {what} of {}. {}",
                self.repository_name,
                answer.describe()
            )));
        }
        Ok(answer.body)
    }

    /// The issue `number` (`getIssue`).
    pub async fn issue(&self, number: i64) -> Result<IssueDetails, GitHubAppError> {
        let issue = self
            .get(&format!("/issues/{number}"), &format!("issue #{number}"))
            .await?;
        Ok(read_issue(&issue, number))
    }

    /// The pull request `number` (`getPullRequestDetails`).
    pub async fn pull_request(&self, number: i64) -> Result<PullRequestDetails, GitHubAppError> {
        let pull_request = self
            .get(
                &format!("/pulls/{number}"),
                &format!("pull request #{number}"),
            )
            .await?;
        Ok(read_pull_request(&pull_request, number))
    }

    /// The first `max_files` files the pull request `number` changes (`listPullRequestFiles`):
    /// capped rather than read whole, since a diff a prompt cannot hold is not helped by
    /// reading more of it.
    pub async fn pull_request_files(
        &self,
        number: i64,
        max_files: usize,
    ) -> Result<Vec<PullRequestFile>, GitHubAppError> {
        let mut files: Vec<PullRequestFile> = Vec::new();
        let mut page = 1;
        while files.len() < max_files {
            let answered = self
                .get(
                    &format!("/pulls/{number}/files?per_page={FILES_PER_PAGE}&page={page}"),
                    &format!("the files of pull request #{number}"),
                )
                .await?;
            let page_files = answered.as_array().cloned().unwrap_or_default();
            files.extend(page_files.iter().map(read_pull_request_file));
            if page_files.len() < FILES_PER_PAGE {
                break;
            }
            page += 1;
        }
        files.truncate(max_files);
        Ok(files)
    }

    /// The newest `max_comments` comments on the issue or pull request `number`, oldest first,
    /// as a person reads them (`listIssueComments`): on a long thread the comment that asked
    /// for this run is on the last page, not the first. The App's own are among them; what
    /// to do with them is the caller's to decide.
    pub async fn comments(
        &self,
        number: i64,
        max_comments: usize,
    ) -> Result<Vec<IssueComment>, GitHubAppError> {
        let per_page = max_comments.clamp(1, 100);
        let answered = self
            .get(
                &format!(
                    "/issues/{number}/comments?sort=created&direction=desc&per_page={per_page}"
                ),
                &format!("the comments of #{number}"),
            )
            .await?;
        let mut comments: Vec<IssueComment> = answered
            .as_array()
            .map(|comments| comments.iter().map(read_issue_comment).collect())
            .unwrap_or_default();
        comments.truncate(max_comments);
        comments.reverse();
        Ok(comments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_issue_and_a_pull_request_are_read_as_node_reads_them() {
        let issue = read_issue(
            &json!({
                "number": 42,
                "title": "Race in checkout",
                "body": null,
                "html_url": "https://github.com/acme/web/issues/42",
                "user": { "login": "octo" },
                "labels": [{ "name": "bug" }, "p1", { "name": "" }],
            }),
            7,
        );
        assert_eq!(issue.number, 42);
        assert_eq!(issue.body, "");
        assert_eq!(issue.state, "open");
        assert_eq!(issue.author_login, "octo");
        assert_eq!(issue.labels, vec!["bug".to_string(), "p1".to_string()]);
        assert!(!issue.is_pull_request);

        let pull_request = read_pull_request(
            &json!({
                "title": "Fix race",
                "head": { "ref": "fix-race", "sha": "abc123", "repo": { "full_name": "fork/web" } },
                "base": { "ref": "main" },
                "draft": true,
                "merged_at": null,
                "changed_files": 3,
                "additions": 10,
                "deletions": 2,
            }),
            9,
        );
        assert_eq!(pull_request.number, 9);
        assert_eq!(pull_request.head_ref_name, "fix-race");
        assert_eq!(pull_request.head_sha, "abc123");
        assert_eq!(pull_request.base_ref_name, "main");
        assert_eq!(
            pull_request.head_repository_full_name.as_deref(),
            Some("fork/web")
        );
        assert!(pull_request.is_draft);
        assert!(!pull_request.is_merged);
        assert_eq!(
            (
                pull_request.changed_files_count,
                pull_request.additions,
                pull_request.deletions
            ),
            (3, 10, 2)
        );
    }

    #[test]
    fn a_pull_request_from_another_repository_is_from_a_fork() {
        let from = |full_name: Value| {
            read_pull_request(
                &json!({ "head": { "ref": "fix", "repo": { "full_name": full_name } } }),
                1,
            )
            .is_from_fork("Acme", "web")
        };
        assert!(!from(json!("acme/Web")));
        assert!(from(json!("someone/web")));
        // A deleted fork's repository is answered as none.
        assert!(from(Value::Null));
        assert!(read_pull_request(&json!({ "head": { "repo": null } }), 1).is_from_fork("a", "b"));
    }

    #[test]
    fn a_collaborators_role_is_read_before_the_permission_it_collapses_to() {
        let read = |answer: Value| RepositoryPermission::read(&answer);
        assert_eq!(
            read(json!({ "permission": "write", "role_name": "maintain" })),
            RepositoryPermission::Maintain
        );
        assert_eq!(
            read(json!({ "permission": "read", "role_name": "triage" })),
            RepositoryPermission::Triage
        );
        // A custom role is read as the permission GitHub collapses it to.
        assert_eq!(
            read(json!({ "permission": "write", "role_name": "release-manager" })),
            RepositoryPermission::Write
        );
        assert_eq!(
            read(json!({ "permission": "Admin" })),
            RepositoryPermission::Admin
        );
        assert_eq!(read(json!({})), RepositoryPermission::None);
        for (permission, may) in [
            (RepositoryPermission::None, false),
            (RepositoryPermission::Read, false),
            (RepositoryPermission::Triage, false),
            (RepositoryPermission::Write, true),
            (RepositoryPermission::Maintain, true),
            (RepositoryPermission::Admin, true),
        ] {
            assert_eq!(permission.can_command_app(), may, "{}", permission.as_str());
        }
    }

    #[test]
    fn a_comment_by_an_app_is_a_bots_and_a_binary_file_has_no_patch() {
        let by_app = read_issue_comment(&json!({
            "id": 5,
            "body": "On it",
            "user": { "login": "oneuptime[bot]", "type": "Bot" },
            "created_at": "2026-12-01T10:00:00Z",
        }));
        assert!(by_app.is_bot);
        let by_name = read_issue_comment(&json!({ "user": { "login": "Helper[BOT]" } }));
        assert!(by_name.is_bot);
        let by_person = read_issue_comment(&json!({ "user": { "login": "octo", "type": "User" } }));
        assert!(!by_person.is_bot);

        let binary = read_pull_request_file(&json!({
            "filename": "logo.png",
            "status": "added",
            "additions": 0,
            "deletions": 0,
        }));
        assert_eq!(binary.patch, None);
        assert_eq!(binary.previous_filename, None);
    }
}
