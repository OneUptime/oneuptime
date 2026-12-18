//! A repository's history on GitHub, read as the OneUptime GitHub App (Node's `GitHubCommits`,
//! as `CodeHostCommits.gitHub` reads it): the commits between two commits and the files they
//! touched, one commit with its files (and their diffs), a file's recent commits, and the pull
//! requests a commit came from. One token reads it all - that repository's contents, pull
//! requests and metadata, nothing else - minted at the first read.
//!
//! The parsers are pure, so the shapes GitHub answers with are pinned by tests without a
//! network.

use std::sync::Arc;

use serde_json::Value;
use tokio::sync::OnceCell;

use super::{encode, GitHubApp, GitHubAppError};
use crate::hosts::types::{
    js_number, read_string, safe_integer, CodeHostChangedFile, CodeHostCommitFile,
    CodeHostCommitRange, CodeHostCommitSummary, CodeHostPullRequestSummary,
};

/// The permissions a repository's history is read with.
pub const COMMIT_READ_PERMISSIONS: &[(&str, &str)] = &[
    ("contents", "read"),
    ("pull_requests", "read"),
    ("metadata", "read"),
];

/// The most commits and files a reply keeps (`MAX_COMMITS`, `MAX_FILES`).
pub const MAX_COMMITS: usize = 30;
pub const MAX_FILES: usize = 50;

/// The commits of a file read by default.
const DEFAULT_FILE_COMMITS: usize = 10;

/// The most digits of a pull request's number read from a message.
const MAX_REFERENCE_DIGITS: usize = 9;

/// A count GitHub answered, or 0 (`asNumber`).
fn count(raw: Option<&Value>) -> u64 {
    js_number(raw)
        .filter(|number| number.is_finite() && *number > 0.0)
        .map_or(0, |number| number as u64)
}

/// A text GitHub answered, when it is not empty.
fn non_empty(raw: Option<&Value>) -> Option<String> {
    Some(read_string(raw)).filter(|text| !text.is_empty())
}

/// The entries of a list GitHub answered that are objects.
fn objects(raw: Option<&Value>) -> impl Iterator<Item = &Value> {
    raw.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| entry.is_object())
}

/// The pull requests a commit's message names: `(#482)` at the end of a squash merge, `Merge
/// pull request #482 from` (`pullRequestNumbersFromMessage`), each once, in order.
pub fn pull_request_numbers_from_message(message: &str) -> Vec<u64> {
    let mut found: Vec<(usize, u64)> = Vec::new();
    for marker in ["(#", "Merge pull request #"] {
        for (at, _) in message.match_indices(marker) {
            let rest = message.get(at + marker.len()..).unwrap_or_default();
            let digits: String = rest
                .chars()
                .take_while(char::is_ascii_digit)
                .take(MAX_REFERENCE_DIGITS)
                .collect();
            if digits.is_empty() {
                continue;
            }
            // `(#482)` ends where its digits do; a merge's number is its first nine digits.
            let closes = rest
                .get(digits.len()..)
                .is_some_and(|after| after.starts_with(')'));
            if marker == "(#" && !closes {
                continue;
            }
            if let Ok(number) = digits.parse::<u64>() {
                found.push((at, number));
            }
        }
    }
    found.sort_by_key(|(at, _)| *at);
    let mut numbers: Vec<u64> = Vec::new();
    for (_, number) in found {
        if !numbers.contains(&number) {
            numbers.push(number);
        }
    }
    numbers
}

/// One commit as GitHub's commits and compare APIs list it (`parseCommit`).
pub fn parse_commit(json: &Value) -> CodeHostCommitSummary {
    let commit = json.get("commit");
    let author = commit.and_then(|commit| commit.get("author"));
    let full_message = read_string(commit.and_then(|commit| commit.get("message")));
    let login = non_empty(json.get("author").and_then(|author| author.get("login")));
    CodeHostCommitSummary {
        sha: read_string(json.get("sha")),
        message: full_message
            .split('\n')
            .next()
            .unwrap_or_default()
            .trim()
            .to_string(),
        author_name: non_empty(author.and_then(|author| author.get("name")))
            .or_else(|| login.clone())
            .unwrap_or_else(|| "unknown".to_string()),
        author_login: login,
        date: non_empty(author.and_then(|author| author.get("date"))),
        pull_request_numbers: pull_request_numbers_from_message(&full_message),
    }
}

/// The files of a commit or a compare, counted (`parseFiles`).
pub fn parse_files(files: Option<&Value>) -> Vec<CodeHostCommitFile> {
    objects(files)
        .map(|file| CodeHostCommitFile {
            path: read_string(file.get("filename")),
            status: read_string(file.get("status")),
            additions: Some(count(file.get("additions"))),
            deletions: Some(count(file.get("deletions"))),
        })
        .filter(|file| !file.path.is_empty())
        .collect()
}

/// A commit's files with their diffs where GitHub includes them
/// (`parseCommitFilesWithPatches`).
pub fn parse_commit_files_with_patches(files: Option<&Value>) -> Vec<CodeHostChangedFile> {
    objects(files)
        .map(|file| CodeHostChangedFile {
            filename: read_string(file.get("filename")),
            previous_filename: non_empty(file.get("previous_filename")),
            status: non_empty(file.get("status")).unwrap_or_else(|| "modified".to_string()),
            additions: count(file.get("additions")),
            deletions: count(file.get("deletions")),
            patch: non_empty(file.get("patch")),
        })
        .filter(|file| !file.filename.is_empty())
        .collect()
}

/// A list of commits, those with a SHA (`parseCommitList`).
pub fn parse_commit_list(json: Option<&Value>) -> Vec<CodeHostCommitSummary> {
    objects(json)
        .map(parse_commit)
        .filter(|commit| !commit.sha.is_empty())
        .collect()
}

/// GitHub's compare, newest commit first and capped (`parseCompare`).
pub fn parse_compare(json: &Value) -> CodeHostCommitRange {
    let mut commits: Vec<CodeHostCommitSummary> =
        objects(json.get("commits")).map(parse_commit).collect();
    commits.reverse();
    let files = parse_files(json.get("files"));
    let listed = u64::try_from(commits.len()).unwrap_or(u64::MAX);
    let total_commits = Some(count(json.get("total_commits")))
        .filter(|total| *total > 0)
        .unwrap_or(listed);
    let is_truncated =
        commits.len() > MAX_COMMITS || total_commits > listed || files.len() > MAX_FILES;
    CodeHostCommitRange {
        status: read_string(json.get("status")),
        total_commits,
        commits: commits.into_iter().take(MAX_COMMITS).collect(),
        files: files.into_iter().take(MAX_FILES).collect(),
        is_truncated,
    }
}

/// The pull requests GitHub lists for a commit, those with a number (`parsePullRequests`).
pub fn parse_pull_requests(json: Option<&Value>) -> Vec<CodeHostPullRequestSummary> {
    objects(json)
        .filter_map(|pull_request| {
            let number = safe_integer(js_number(pull_request.get("number")))
                .filter(|number| *number > 0)
                .and_then(|number| u64::try_from(number).ok())?;
            Some(CodeHostPullRequestSummary {
                number,
                title: read_string(pull_request.get("title")),
                author_login: non_empty(
                    pull_request.get("user").and_then(|user| user.get("login")),
                ),
                merged_at: non_empty(pull_request.get("merged_at")),
                url: read_string(pull_request.get("html_url")),
            })
        })
        .collect()
}

/// A repository's history on GitHub: the App, the repository, and its token once minted.
pub struct CommitHistory {
    app: Arc<GitHubApp>,
    installation_id: String,
    owner: String,
    name: String,
    token: OnceCell<String>,
}

/// The token is a credential: only the repository is printed.
impl std::fmt::Debug for CommitHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommitHistory")
            .field("repository", &format!("{}/{}", self.owner, self.name))
            .finish_non_exhaustive()
    }
}

impl CommitHistory {
    /// The history of `owner/name`, read through `installation_id` of `app` (`CodeHostCommits
    /// .gitHub`). Nothing is asked of GitHub until the first read.
    pub fn new(
        app: Arc<GitHubApp>,
        installation_id: impl Into<String>,
        owner: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            app,
            installation_id: installation_id.into(),
            owner: owner.into(),
            name: name.into(),
            token: OnceCell::new(),
        }
    }

    /// The repository, as messages name it.
    fn repository(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// What GitHub answered for `path` of the repository, the token minted at the first read.
    async fn get(&self, path: &str, what: &str) -> Result<Value, GitHubAppError> {
        let token = self
            .token
            .get_or_try_init(|| {
                self.app.repository_token(
                    &self.installation_id,
                    &self.owner,
                    &self.name,
                    COMMIT_READ_PERMISSIONS,
                )
            })
            .await?;
        let doing = format!(
            "OneUptime asked GitHub for {what} of {}, and",
            self.repository()
        );
        let url = format!(
            "{}/repos/{}/{}{path}",
            self.app.api_base,
            encode(&self.owner),
            encode(&self.name)
        );
        let answer = self
            .app
            .send(self.app.http()?.get(url).bearer_auth(token), &doing)
            .await?;
        if !answer.is_success() {
            return Err(GitHubAppError::Failed(format!(
                "GitHub did not answer {what} of {}. {}",
                self.repository(),
                answer.describe()
            )));
        }
        Ok(answer.body)
    }

    /// The commits from `base` to `head`, and the files they touched (`compare`).
    pub async fn compare(
        &self,
        base: &str,
        head: &str,
    ) -> Result<CodeHostCommitRange, GitHubAppError> {
        let answer = self
            .get(
                &format!("/compare/{}...{}", encode(base), encode(head)),
                "how two commits compare",
            )
            .await?;
        Ok(parse_compare(&answer))
    }

    /// One commit, and the files it touched (`getCommit`).
    pub async fn commit(
        &self,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostCommitFile>), GitHubAppError> {
        let answer = self
            .get(&format!("/commits/{}", encode(sha)), "a commit")
            .await?;
        let mut files = parse_files(answer.get("files"));
        files.truncate(MAX_FILES);
        Ok((parse_commit(&answer), files))
    }

    /// One commit, and the files it changed with their diffs where GitHub has them
    /// (`getCommitWithPatches`).
    pub async fn commit_with_patches(
        &self,
        sha: &str,
    ) -> Result<(CodeHostCommitSummary, Vec<CodeHostChangedFile>), GitHubAppError> {
        let answer = self
            .get(&format!("/commits/{}", encode(sha)), "a commit")
            .await?;
        let mut files = parse_commit_files_with_patches(answer.get("files"));
        files.truncate(MAX_FILES);
        Ok((parse_commit(&answer), files))
    }

    /// The recent commits that touched `file_path`, newest first (`listCommitsForFile`): at
    /// most `limit` (10 when none, at most [`MAX_COMMITS`]), at `reference` when one is given.
    pub async fn commits_of_file(
        &self,
        file_path: &str,
        reference: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<CodeHostCommitSummary>, GitHubAppError> {
        let per_page = limit.unwrap_or(DEFAULT_FILE_COMMITS).clamp(1, MAX_COMMITS);
        let mut query = format!("path={}&per_page={per_page}", encode(file_path));
        if let Some(reference) = reference
            .map(str::trim)
            .filter(|reference| !reference.is_empty())
        {
            query.push_str(&format!("&sha={}", encode(reference)));
        }
        let answer = self
            .get(&format!("/commits?{query}"), "a file's commits")
            .await?;
        let mut commits = parse_commit_list(Some(&answer));
        commits.truncate(per_page);
        Ok(commits)
    }

    /// The pull requests a commit belongs to (`listPullRequestsForCommit`).
    pub async fn pull_requests_of_commit(
        &self,
        sha: &str,
    ) -> Result<Vec<CodeHostPullRequestSummary>, GitHubAppError> {
        let answer = self
            .get(
                &format!("/commits/{}/pulls", encode(sha)),
                "the pull requests of a commit",
            )
            .await?;
        Ok(parse_pull_requests(Some(&answer)))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_commits_pull_requests_are_read_from_its_message() {
        assert_eq!(
            pull_request_numbers_from_message(
                "Merge pull request #482 from acme/fix\n\nFix the cart (#12) (#482) (#x) (#1234567890)"
            ),
            [482, 12]
        );
        // GitHub's own pattern takes the first nine digits of a merge's number.
        assert_eq!(
            pull_request_numbers_from_message("Merge pull request #1234567890"),
            [123_456_789]
        );
        assert!(pull_request_numbers_from_message("no pull request").is_empty());
    }

    #[test]
    fn a_commit_and_its_files_are_read_as_github_lists_them() {
        let commit = parse_commit(&json!({
            "sha": "abc1234",
            "commit": { "message": "  Fix the cart (#12)\n\nbody", "author": { "name": "", "date": "2026-12-01T10:00:00Z" } },
            "author": { "login": "ada" },
        }));
        assert_eq!(
            commit,
            CodeHostCommitSummary {
                sha: "abc1234".to_string(),
                message: "Fix the cart (#12)".to_string(),
                author_name: "ada".to_string(),
                author_login: Some("ada".to_string()),
                date: Some("2026-12-01T10:00:00Z".to_string()),
                pull_request_numbers: vec![12],
            }
        );
        assert_eq!(parse_commit(&json!({})).author_name, "unknown");
        let files = json!([
            { "filename": "a.ts", "status": "modified", "additions": 3, "deletions": 1, "patch": "@@ -1 +1 @@" },
            { "filename": "b.ts", "previous_filename": "old.ts", "status": "renamed" },
            { "filename": "", "status": "added" },
            "not a file",
        ]);
        assert_eq!(
            parse_files(Some(&files)),
            vec![
                CodeHostCommitFile {
                    path: "a.ts".to_string(),
                    status: "modified".to_string(),
                    additions: Some(3),
                    deletions: Some(1)
                },
                CodeHostCommitFile {
                    path: "b.ts".to_string(),
                    status: "renamed".to_string(),
                    additions: Some(0),
                    deletions: Some(0)
                },
            ]
        );
        assert_eq!(
            parse_commit_files_with_patches(Some(&files))
                .into_iter()
                .map(|file| (file.filename, file.previous_filename, file.patch))
                .collect::<Vec<_>>(),
            vec![
                ("a.ts".to_string(), None, Some("@@ -1 +1 @@".to_string())),
                ("b.ts".to_string(), Some("old.ts".to_string()), None),
            ]
        );
    }

    #[test]
    fn a_compare_is_read_newest_first_and_says_when_it_holds_more() {
        let commits: Vec<Value> = (0..32)
            .map(|index| json!({ "sha": format!("{index:07x}"), "commit": { "message": format!("commit {index}") } }))
            .collect();
        let range = parse_compare(&json!({
            "status": "ahead",
            "total_commits": 40,
            "commits": commits,
            "files": [{ "filename": "a.ts", "status": "modified", "additions": 1, "deletions": 0 }],
        }));
        assert_eq!(range.status, "ahead");
        assert_eq!(range.total_commits, 40);
        assert_eq!(range.commits.len(), MAX_COMMITS);
        assert_eq!(
            range.commits.first().map(|commit| commit.message.as_str()),
            Some("commit 31")
        );
        assert!(range.is_truncated);
        let small = parse_compare(&json!({ "status": "identical", "commits": [] }));
        assert_eq!((small.total_commits, small.is_truncated), (0, false));
    }

    #[test]
    fn a_commits_pull_requests_are_those_with_a_number() {
        assert_eq!(
            parse_pull_requests(Some(&json!([
                { "number": 12, "title": "Fix", "user": { "login": "ada" }, "merged_at": "2026-12-01T11:00:00Z", "html_url": "https://github.com/acme/web/pull/12" },
                { "number": 0, "title": "none" },
                { "title": "no number" },
            ]))),
            vec![CodeHostPullRequestSummary {
                number: 12,
                title: "Fix".to_string(),
                author_login: Some("ada".to_string()),
                merged_at: Some("2026-12-01T11:00:00Z".to_string()),
                url: "https://github.com/acme/web/pull/12".to_string(),
            }]
        );
    }
}
