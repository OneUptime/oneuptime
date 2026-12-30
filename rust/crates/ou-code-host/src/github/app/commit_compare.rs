//! Whether one commit contains another on GitHub (Node's `GitHubCommits.compare`, as
//! `FixProductionVerifier` asks it): GitHub's compare of a merged fix's commit with a deploy's,
//! read with a token of the fix's installation that reads commits and pull requests and nothing
//! else (`FixProductionVerifier.tokenFor`).

use serde_json::{json, Map, Value};

use super::{encode, GitHubApp, GitHubAppError, Minted};

/// The permissions of the token a merged fix's commits are compared with: the repository's
/// contents (its commits), its pull requests, and the metadata GitHub requires of every
/// installation token.
pub const COMMIT_READ_PERMISSIONS: &[(&str, &str)] = &[
    ("contents", "read"),
    ("metadata", "read"),
    ("pull_requests", "read"),
];

/// Files GitHub lists per page of a pull request's files, at most (`PULL_REQUEST_FILES_PER_PAGE`).
pub const PULL_REQUEST_FILES_PER_PAGE: usize = 100;

/// The most pages of a pull request's files read: 300 files (`MAX_PULL_REQUEST_FILE_PAGES`).
pub const MAX_PULL_REQUEST_FILE_PAGES: u32 = 3;

/// A token of one installation that reads its repositories' commits and pull requests. The
/// token is never printed.
pub struct CommitReadToken {
    token: String,
}

impl std::fmt::Debug for CommitReadToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommitReadToken").finish_non_exhaustive()
    }
}

/// What GitHub's compare of two commits answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitComparison {
    /// How `head` relates to `base`, as GitHub said it (`status`: `ahead`, `behind`,
    /// `identical` or `diverged` - or a word GitHub does not document).
    Answered(String),
    /// GitHub knows no such commit in the repository, or no history the two share (HTTP 404
    /// or 422): an answer that holds for good.
    Unrelated,
}

impl GitHubApp {
    /// A token of installation `installation_id` that reads its repositories' commits and pull
    /// requests (`getInstallationAccessToken` with [`COMMIT_READ_PERMISSIONS`]).
    pub async fn commit_read_token(
        &self,
        installation_id: &str,
    ) -> Result<CommitReadToken, GitHubAppError> {
        let permissions: Map<String, Value> = COMMIT_READ_PERMISSIONS
            .iter()
            .map(|(name, access)| ((*name).to_string(), json!(access)))
            .collect();
        match self
            .mint(installation_id, &json!({ "permissions": permissions }))
            .await?
        {
            Minted::Token(minted) => Ok(CommitReadToken {
                token: minted.token,
            }),
            Minted::Unprocessable(description) => Err(GitHubAppError::Failed(format!(
                "GitHub refused a token for installation {installation_id}. {description}"
            ))),
        }
    }

    /// GitHub's compare of `base` with `head` in `owner/repository` (`GitHubCommits.compare`):
    /// how `head` relates to `base`. A refusal other than GitHub knowing no such commit fails
    /// the call with what GitHub said.
    pub async fn compare_commits(
        &self,
        token: &CommitReadToken,
        owner: &str,
        repository: &str,
        base: &str,
        head: &str,
    ) -> Result<CommitComparison, GitHubAppError> {
        let url = format!(
            "{}/repos/{}/{}/compare/{}...{}",
            self.api_base,
            encode(owner),
            encode(repository),
            encode(base),
            encode(head)
        );
        let doing = format!(
            "OneUptime asked GitHub how {head} compares with {base} in {owner}/{repository}, and"
        );
        let answer = self
            .send(self.http()?.get(url).bearer_auth(&token.token), &doing)
            .await?;
        if answer.status == 404 || answer.status == 422 {
            return Ok(CommitComparison::Unrelated);
        }
        if !answer.is_success() {
            return Err(GitHubAppError::Failed(format!(
                "GitHub did not compare {head} with {base} in {owner}/{repository}. {}",
                answer.describe()
            )));
        }
        Ok(CommitComparison::Answered(
            answer
                .body
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ))
    }

    /// The diff of each file pull request `number` changes in `owner/repository` - "" for a
    /// binary file, or one too large for GitHub to show - read with `token`, at most
    /// [`MAX_PULL_REQUEST_FILE_PAGES`] pages (`GitHubCommits.listPullRequestFilePatches`). None
    /// when GitHub knows no such pull request.
    pub async fn pull_request_file_patches(
        &self,
        token: &CommitReadToken,
        owner: &str,
        repository: &str,
        number: i64,
    ) -> Result<Option<Vec<String>>, GitHubAppError> {
        let mut patches: Vec<String> = Vec::new();
        for page in 1..=MAX_PULL_REQUEST_FILE_PAGES {
            let url = format!(
                "{}/repos/{}/{}/pulls/{number}/files?per_page={PULL_REQUEST_FILES_PER_PAGE}&page={page}",
                self.api_base,
                encode(owner),
                encode(repository)
            );
            let doing = format!(
                "OneUptime asked GitHub for the files of pull request #{number} of {owner}/{repository}, and"
            );
            let answer = self
                .send(self.http()?.get(url).bearer_auth(&token.token), &doing)
                .await?;
            if answer.status == 404 {
                return Ok(None);
            }
            if !answer.is_success() {
                return Err(GitHubAppError::Failed(format!(
                    "GitHub did not list the files of pull request #{number} of {owner}/{repository}. {}",
                    answer.describe()
                )));
            }
            let files = answer.body.as_array().cloned().unwrap_or_default();
            patches.extend(files.iter().filter(|file| file.is_object()).map(|file| {
                file.get("patch")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            }));
            if files.len() < PULL_REQUEST_FILES_PER_PAGE {
                break;
            }
        }
        Ok(Some(patches))
    }
}
