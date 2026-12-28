//! A code fix's pull request, opened by OneUptime itself rather than by the worker that
//! pushed its branch (Node's `CodeFixPullRequestOpener`, issue #8916): what a worker's ask
//! to open one says, whether its branch is the run's, and the opening - on GitHub, through
//! the OneUptime GitHub App, with a token for that one repository that never leaves the
//! server.
//!
//! On GitLab, Forgejo and Gitea it is opened through the repository's connection, with the
//! connection's token, which stays on the server - a merge request on GitLab, a pull request
//! on the others - while OneUptime's server reaches the host
//! ([`CodeHostConnectionApi`]).
//!
//! A new pull request then asks the code owners of what it changes to review it
//! ([`reviewers`]); that they cannot be asked never fails it.
//!
//! Nothing is opened but what the host opened: where the host cannot be reached through the
//! connection now, or the server has nothing to reach it with, it is refused, saying so, as
//! is a GitHub repository on a server with no GitHub App. A Git repository gets a pushed
//! branch, never a pull request, as in Node.

use std::fmt;
use std::sync::Arc;

use ou_code_host::code_owners::CodeOwnerReviewers;
use ou_code_host::github::app::conversation::ConversationRepository;
use ou_code_host::github::app::{FixPullRequest, GitHubApp, OpenedPullRequest};
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpErrorKind, CodeHostTransport, GuardedTransport,
};
use ou_code_host::hosts::types::CodeHostOpenedPullRequest;
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::reproduction::FixReproductionEvidence;
use ou_db_pg::PgService;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::reviewers::{self, NewPullRequest};
use crate::store::{AiPipelineStore, CodeFixRepositoryRecord};
use crate::AiError;

/// The longest description a pull request is opened with; a longer one is cut, saying so.
pub const MAX_PULL_REQUEST_BODY_LENGTH: usize = 65536;

/// The longest title a pull request is opened with.
pub const MAX_PULL_REQUEST_TITLE_LENGTH: usize = 255;

/// The longest branch name taken.
pub const MAX_BRANCH_NAME_LENGTH: usize = 255;

/// What ends a description cut to [`MAX_PULL_REQUEST_BODY_LENGTH`].
const BODY_TRUNCATION_NOTICE: &str = "\n\n---\n\n> _This description was truncated because it exceeded the maximum pull request description length._";

/// The characters Git refuses in a branch name, besides control characters and space.
const FORBIDDEN_BRANCH_CHARACTERS: [char; 6] = ['~', '^', ':', '?', '*', '['];

/// A request that names no task.
pub const NO_TASK_MESSAGE: &str =
    "The request names no task. Send the taskId of the run this pull request is for.";

/// A request that names no repository.
pub const NO_REPOSITORY_MESSAGE: &str = "The request names no code repository. Send the codeRepositoryId of the repository to open the pull request in.";

/// A request whose pull request has no title.
pub const NO_TITLE_MESSAGE: &str = "The pull request has no title. Send one with the request.";

/// A task that is no code fix, or none the worker may work on.
pub const TASK_NOT_FOUND_MESSAGE: &str =
    "OneUptime could not find this task. It may have finished, or belong to another worker.";

/// A task whose recipe opens no pull request: a revision, a review.
pub const OPENS_NO_PULL_REQUEST_MESSAGE: &str =
    "This task opens no pull request: it works on one that is open already, or changes nothing.";

/// A repository that is not one of the task's project.
pub const REPOSITORY_NOT_IN_PROJECT_MESSAGE: &str = "OneUptime could not find this code repository in the task's project. Send the codeRepositoryId of one of its repositories.";

/// A request from Code, for another repository than the one it was asked in.
pub const ASKED_IN_ANOTHER_REPOSITORY_MESSAGE: &str =
    "This task was asked in another repository, and works only there.";

/// A branch that is not the run's, or is the branch it would be merged into.
pub const NOT_THE_RUNS_BRANCH_MESSAGE: &str = "OneUptime opens a pull request only from the branch this task pushed, whose name ends with the first eight characters of the task's id, into another branch.";

/// A GitHub repository whose installation is not its project's.
pub const GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE: &str = "This repository's GitHub App installation is not connected to its project. Please reconnect the GitHub App from Project Settings.";

/// A Git repository: no host API to open a pull request with.
pub const GIT_REPOSITORY_GETS_NO_PULL_REQUEST_MESSAGE: &str = "A Git repository gets a pushed branch, not a pull request: OneUptime has no API to open one on its server.";

/// A server with no GitHub App to open pull requests and post reviews as.
pub const GITHUB_APP_NOT_CONFIGURED_MESSAGE: &str = "This OneUptime server has no GitHub App configured (GITHUB_APP_ID and GITHUB_APP_PRIVATE_KEY are not set), so it cannot open pull requests or post reviews on GitHub.";

/// A worker's ask to open its fix's pull request (`FixPullRequestRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixPullRequestRequest {
    /// The repository to open it in.
    pub code_repository_id: String,
    /// The branch the run pushed.
    pub head_ref_name: String,
    /// The branch it is to be merged into.
    pub base_ref_name: String,
    /// Its title, trimmed and held to [`MAX_PULL_REQUEST_TITLE_LENGTH`].
    pub title: String,
    /// Its description, held to [`MAX_PULL_REQUEST_BODY_LENGTH`].
    pub body: String,
    /// How the worker's build and test of the change went, when it says so in a word this
    /// server knows ([`read_verification_status`]).
    pub runner_verification_status: Option<String>,
    /// What that verification says.
    pub runner_verification_summary: Option<String>,
    /// Whether a test reproduced the problem before the fix.
    pub reproduction: Option<FixReproductionEvidence>,
    /// The files the change touches, whose code owners are asked to review it: none when the
    /// worker said none, or asked for no reviews (`requestCodeOwnersReview: false`).
    pub changed_files: Vec<String>,
}

/// The words a worker's build and test of a change can end in (`FixVerificationStatus`).
pub const VERIFICATION_STATUSES: [&str; 3] = ["Passed", "Failed", "Skipped"];

/// A verification status a worker sent, when this server knows it: the column is a typed
/// word, and the worker may be older or newer than this server.
pub fn read_verification_status(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|status| VERIFICATION_STATUSES.contains(status))
        .map(ToString::to_string)
}

impl FixPullRequestRequest {
    /// The request `data` makes (`readRequest`), or why it is none. The Runner's names for
    /// the branches and the description (`headBranch`, `baseBranch`, `description`) are
    /// read where Node's (`headRefName`, `baseRefName`, `body`) are missing.
    pub fn read(data: &Map<String, Value>) -> Result<Self, AiError> {
        let code_repository_id = data
            .get("codeRepositoryId")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| AiError::BadData(NO_REPOSITORY_MESSAGE.to_string()))?
            .to_string();
        let head_ref_name = read_branch(
            data.get("headRefName").or_else(|| data.get("headBranch")),
            "headRefName",
        )?;
        let base_ref_name = read_branch(
            data.get("baseRefName").or_else(|| data.get("baseBranch")),
            "baseRefName",
        )?;
        let title = data
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .ok_or_else(|| AiError::BadData(NO_TITLE_MESSAGE.to_string()))?;
        let body = data
            .get("body")
            .or_else(|| data.get("description"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        Ok(Self {
            code_repository_id,
            head_ref_name,
            base_ref_name,
            title: title.chars().take(MAX_PULL_REQUEST_TITLE_LENGTH).collect(),
            body: truncate_body(body),
            runner_verification_status: read_verification_status(
                data.get("runnerVerificationStatus"),
            ),
            runner_verification_summary: data
                .get("runnerVerificationSummary")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            reproduction: data
                .get("reproductionEvidence")
                .and_then(FixReproductionEvidence::parse),
            changed_files: if data.get("requestCodeOwnersReview") == Some(&Value::Bool(false)) {
                Vec::new()
            } else {
                reviewers::read_changed_files(data.get("changedFiles"))
            },
        })
    }
}

/// The branch `value` names, if Git takes it as a branch name.
fn read_branch(value: Option<&Value>, field: &str) -> Result<String, AiError> {
    let Some(name) = value
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
    else {
        return Err(AiError::BadData(format!(
            "The request names no {field}. Send the name of the branch."
        )));
    };
    if !is_git_branch_name(name) {
        return Err(AiError::BadData(format!(
            "The {field} is not a branch name Git takes. Send one without spaces, \"..\" or the characters Git refuses."
        )));
    }
    Ok(name.to_string())
}

/// Whether Git takes `value` as a branch name (`readBranch`'s rules).
pub fn is_git_branch_name(value: &str) -> bool {
    value.chars().count() <= MAX_BRANCH_NAME_LENGTH
        && !value.starts_with('-')
        && !value.starts_with('/')
        && !value.ends_with('/')
        && !value.ends_with('.')
        && !value.ends_with(".lock")
        && !value.contains("..")
        && !value.contains("//")
        && !value.contains("@{")
        && !value.contains('\\')
        && value != "@"
        && !value.contains(FORBIDDEN_BRANCH_CHARACTERS)
        && value
            .chars()
            .all(|character| u32::from(character) > 32 && u32::from(character) != 127)
}

/// Whether `branch_name` is the run's: named after it, ending with the first eight
/// characters of its id (`isBranchOfRun`).
pub fn is_branch_of_run(branch_name: &str, run_id: &str) -> bool {
    let suffix: String = run_id.chars().take(8).collect::<String>().to_lowercase();
    suffix.chars().count() == 8 && branch_name.to_lowercase().ends_with(&suffix)
}

/// `body`, cut to [`MAX_PULL_REQUEST_BODY_LENGTH`] with a note saying so (`truncateBody`).
pub fn truncate_body(body: &str) -> String {
    if body.chars().count() <= MAX_PULL_REQUEST_BODY_LENGTH {
        return body.to_string();
    }
    let kept = MAX_PULL_REQUEST_BODY_LENGTH - BODY_TRUNCATION_NOTICE.chars().count();
    format!(
        "{}{BODY_TRUNCATION_NOTICE}",
        body.chars().take(kept).collect::<String>()
    )
}

/// What a person reads when this server has nothing to reach the repository's host with
/// (no [`CodeHosts`]): none was opened, and none is recorded.
pub fn host_not_served_message(kind: CodeRepositoryType) -> String {
    format!(
        "This OneUptime server cannot open a {} on {} yet, so it opened none and recorded none for this task.",
        kind.pull_request_term(),
        kind.as_str()
    )
}

/// What this server reaches GitLab, Forgejo and Gitea with: the database the repositories'
/// connections are read from, and the transport - the egress guard - every request goes
/// through.
#[derive(Clone)]
pub struct CodeHosts {
    db: Arc<PgService>,
    transport: Arc<dyn CodeHostTransport>,
    /// Whether the server keeps out private addresses (`DataSourceEgressGuard
    /// .shouldBlockPrivateAddresses`): a global Runner reaches a private network only where
    /// the server does.
    blocks_private_addresses: bool,
    /// The release this server runs (`APP_VERSION`), which a Runner too old for a
    /// repository is told to update to.
    server_version: Option<String>,
}

impl CodeHosts {
    /// Reads connections with `db`, reaches their servers through `transport`.
    pub fn new(db: Arc<PgService>, transport: Arc<dyn CodeHostTransport>) -> Self {
        Self {
            db,
            transport,
            blocks_private_addresses: false,
            server_version: None,
        }
    }

    /// What the server reaches them with in production: the egress guard, which keeps out
    /// private addresses where `block_private` (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, and
    /// always on OneUptime Cloud).
    pub fn guarded(db: Arc<PgService>, block_private: bool) -> Self {
        let mut code_hosts = Self::new(db, Arc::new(GuardedTransport::new(block_private)));
        code_hosts.blocks_private_addresses = block_private;
        code_hosts
    }

    /// Says the server keeps out private addresses, as [`Self::guarded`] does - for a test
    /// that reaches its own servers through another transport.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_private_addresses_blocked(mut self, blocks: bool) -> Self {
        self.blocks_private_addresses = blocks;
        self
    }

    /// The release this server runs (`APP_VERSION`), named to a Runner too old for a
    /// repository.
    pub fn with_server_version(mut self, version: Option<String>) -> Self {
        self.server_version = version.filter(|version| !version.is_empty());
        self
    }

    /// The database the connections are read from.
    pub(crate) fn db(&self) -> &Arc<PgService> {
        &self.db
    }

    /// The transport every request to a Git server goes through.
    pub(crate) fn transport(&self) -> &Arc<dyn CodeHostTransport> {
        &self.transport
    }

    /// Whether the server keeps out private addresses.
    pub(crate) fn blocks_private_addresses(&self) -> bool {
        self.blocks_private_addresses
    }

    /// The release this server runs, when known.
    pub(crate) fn server_version(&self) -> Option<&str> {
        self.server_version.as_deref()
    }

    /// The short-lived GitLab tokens code fixes push with, made and revoked through these
    /// connections (`CodeRepositoryMintedTokens`).
    pub fn minted_tokens(&self) -> ou_code_host::minted_tokens::MintedTokens {
        ou_code_host::minted_tokens::MintedTokens::new(
            Arc::clone(&self.db),
            Arc::clone(&self.transport),
        )
    }

    /// The server of repository `repository_id`, through its connection - or none while it
    /// cannot be reached that way (`CodeHostAccess.getConnectionApi`).
    pub async fn connection_api(
        &self,
        repository_id: &str,
    ) -> Result<Option<CodeHostConnectionApi>, AiError> {
        let Ok(repository_id) = Uuid::parse_str(repository_id) else {
            return Ok(None);
        };
        Ok(CodeHostConnectionApi::for_repository(
            Arc::clone(&self.db),
            Arc::clone(&self.transport),
            repository_id,
        )
        .await?)
    }
}

impl CodeHosts {
    /// As [`Self::connection_api`], for reading the repository's code alone, which a plain Git
    /// repository's server answers too (`CodeHostAccess.getReader`).
    pub(crate) async fn reader(
        &self,
        repository_id: Uuid,
    ) -> Result<Option<CodeHostConnectionApi>, ou_db_pg::DbError> {
        CodeHostConnectionApi::for_reading(
            Arc::clone(&self.db),
            Arc::clone(&self.transport),
            repository_id,
        )
        .await
    }
}

impl fmt::Debug for CodeHosts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeHosts")
            .field("transport", &self.transport)
            .finish_non_exhaustive()
    }
}

/// A fix's pull request, opened, and who was asked to review it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedFix {
    /// The pull request, as the host answered it.
    pub pull_request: OpenedPullRequest,
    /// The code owners asked to review it.
    pub asked: CodeOwnerReviewers,
}

/// Opens the fix's pull request on the repository's host (`CodeFixPullRequestOpener.open`),
/// and answers what the host answered - or why it was not opened.
pub async fn open(
    store: &dyn AiPipelineStore,
    github_app: Option<&GitHubApp>,
    code_hosts: Option<&CodeHosts>,
    repository: &CodeFixRepositoryRecord,
    request: &FixPullRequestRequest,
) -> Result<OpenedFix, AiError> {
    match CodeRepositoryType::read(Some(repository.repository_hosted_at.as_str())) {
        CodeRepositoryType::GitHub => open_on_github(store, github_app, repository, request).await,
        CodeRepositoryType::Git => Err(AiError::BadData(
            GIT_REPOSITORY_GETS_NO_PULL_REQUEST_MESSAGE.to_string(),
        )),
        kind => match code_hosts {
            Some(code_hosts) => open_on_code_host(code_hosts, kind, repository, request).await,
            None => Err(AiError::BadData(host_not_served_message(kind))),
        },
    }
}

/// Why it was not opened on GitLab, Forgejo or Gitea, in the host's words.
fn could_not_open(term: &str, error: &CodeHostHttpError) -> AiError {
    AiError::BadData(format!(
        "OneUptime could not open the {term}. {}",
        error.message
    ))
}

/// Whether a failure from creating a pull/merge request on GitLab, Forgejo or Gitea is a
/// transient hiccup (rate limit, 5xx, or dropped connection) worth retrying (#21730).
fn is_transient_open_error(error: &CodeHostHttpError) -> bool {
    match error.kind {
        CodeHostHttpErrorKind::RateLimited => true,
        CodeHostHttpErrorKind::Unavailable => {
            matches!(error.status, None | Some(500 | 502 | 503 | 504))
        }
        _ => false,
    }
}

/// Checks whether an open pull/merge request already exists for `request`'s head/base branch.
async fn find_existing_open_on_code_host(
    api: &mut CodeHostConnectionApi,
    request: &FixPullRequestRequest,
) -> Result<Option<CodeHostOpenedPullRequest>, CodeHostHttpError> {
    let found = match (&api.gitlab, &api.forgejo) {
        (Some(gitlab), _) => {
            gitlab
                .find_open_merge_request(
                    &api.gitlab_project,
                    &request.head_ref_name,
                    &request.base_ref_name,
                )
                .await
        }
        (None, Some(forgejo)) => {
            forgejo
                .find_open_pull_request(
                    &api.owner,
                    &api.name,
                    &request.head_ref_name,
                    &request.base_ref_name,
                )
                .await
        }
        (None, None) => Ok(None),
    };
    api.settle(found).await
}

/// Opens it on GitLab, Forgejo or Gitea through the repository's connection; one open for
/// the branch already (a conflict) is answered as the one it opened (`open`). Retries transient
/// 429/5xx/connection failures up to 3 times, checking for an already-open PR before each retry
/// so a hiccup after pushing never loses the fix or opens two pull requests (#21730).
async fn open_on_code_host(
    code_hosts: &CodeHosts,
    kind: CodeRepositoryType,
    repository: &CodeFixRepositoryRecord,
    request: &FixPullRequestRequest,
) -> Result<OpenedFix, AiError> {
    const MAX_OPEN_RETRIES: u32 = 3;
    const MAX_RETRY_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

    let term = kind.pull_request_term();
    let Some(mut api) = code_hosts.connection_api(&repository.id).await? else {
        return Err(AiError::BadData(format!(
            "OneUptime cannot reach this repository's {} server through its connection now, so it cannot open the {term}. Check the repository's connection in Code.",
            kind.as_str()
        )));
    };
    if api.gitlab.is_none() && api.forgejo.is_none() {
        return Err(AiError::BadData(format!(
            "OneUptime cannot open a {term} on this repository's server."
        )));
    }

    let mut attempt = 0u32;
    let (opened, is_new): (CodeHostOpenedPullRequest, bool) = loop {
        if attempt > 0 {
            if let Ok(Some(existing)) = find_existing_open_on_code_host(&mut api, request).await {
                break (existing, false);
            }
        }
        let created = match (&api.gitlab, &api.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .create_merge_request(
                        &api.gitlab_project,
                        &request.head_ref_name,
                        &request.base_ref_name,
                        &request.title,
                        &request.body,
                    )
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .create_pull_request(
                        &api.owner,
                        &api.name,
                        &request.head_ref_name,
                        &request.base_ref_name,
                        &request.title,
                        &request.body,
                    )
                    .await
            }
            (None, None) => {
                return Err(AiError::BadData(format!(
                    "OneUptime cannot open a {term} on this repository's server."
                )));
            }
        };
        match api.settle(created).await {
            Ok(opened) => break (opened, true),
            Err(error) if error.kind == CodeHostHttpErrorKind::Conflict => {
                match find_existing_open_on_code_host(&mut api, request).await {
                    Ok(Some(existing)) => break (existing, false),
                    Ok(None) => return Err(could_not_open(term, &error)),
                    Err(found_error) => return Err(AiError::BadData(found_error.message)),
                }
            }
            Err(error) if is_transient_open_error(&error) && attempt < MAX_OPEN_RETRIES => {
                let wait = error
                    .retry_after
                    .unwrap_or_else(|| ou_code_host::hosts::http::back_off_delay(attempt))
                    .min(MAX_RETRY_WAIT);
                tokio::time::sleep(wait).await;
                attempt += 1;
            }
            Err(error) => return Err(could_not_open(term, &error)),
        }
    };
    let html_url = if opened.html_url.is_empty() {
        api.pull_request_url(opened.number)
    } else {
        opened.html_url
    };
    let asked = if is_new {
        reviewers::ask_on_code_host(&mut api, kind, new_pull_request(request, opened.number)).await
    } else {
        CodeOwnerReviewers::default()
    };
    Ok(OpenedFix {
        pull_request: OpenedPullRequest {
            id: opened.id,
            number: opened.number,
            html_url,
            title: request.title.clone(),
            is_new,
        },
        asked,
    })
}

/// The pull request `request` opened as `number`, for its reviewers.
fn new_pull_request(request: &FixPullRequestRequest, number: i64) -> NewPullRequest<'_> {
    NewPullRequest {
        number,
        base_ref_name: &request.base_ref_name,
        changed_files: &request.changed_files,
    }
}

/// Opens it on GitHub through the installation the repository's project is bound to - the
/// repository's own, or none (`openOnGitHub`).
async fn open_on_github(
    store: &dyn AiPipelineStore,
    github_app: Option<&GitHubApp>,
    repository: &CodeFixRepositoryRecord,
    request: &FixPullRequestRequest,
) -> Result<OpenedFix, AiError> {
    let app = github_app
        .ok_or_else(|| AiError::BadData(GITHUB_APP_NOT_CONFIGURED_MESSAGE.to_string()))?;
    let bound = store
        .project_github_installation_id(&repository.project_id)
        .await?;
    let installation_id = repository
        .github_app_installation_id
        .as_deref()
        .filter(|id| !id.is_empty());
    let (Some(bound), Some(installation_id)) = (bound, installation_id) else {
        return Err(AiError::BadData(
            GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE.to_string(),
        ));
    };
    if bound != installation_id
        || repository.organization_name.is_empty()
        || repository.repository_name.is_empty()
    {
        return Err(AiError::BadData(
            GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE.to_string(),
        ));
    }
    let pull_request = app
        .open_fix_pull_request(&FixPullRequest {
            installation_id,
            organization_name: &repository.organization_name,
            repository_name: &repository.repository_name,
            base_branch_name: &request.base_ref_name,
            head_branch_name: &request.head_ref_name,
            title: &request.title,
            body: &request.body,
        })
        .await
        .map_err(|error| AiError::BadData(error.to_string()))?;
    let asked = if pull_request.is_new {
        let repository = ConversationRepository {
            installation_id,
            organization_name: &repository.organization_name,
            repository_name: &repository.repository_name,
        };
        let opened = new_pull_request(request, pull_request.number);
        reviewers::ask_on_github(app, repository, opened).await
    } else {
        CodeOwnerReviewers::default()
    };
    Ok(OpenedFix {
        pull_request,
        asked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(data: Value) -> Result<FixPullRequestRequest, AiError> {
        match data {
            Value::Object(map) => FixPullRequestRequest::read(&map),
            _ => Err(AiError::BadData("not an object".to_string())),
        }
    }

    fn refusal(result: Result<FixPullRequestRequest, AiError>) -> String {
        match result {
            Err(AiError::BadData(message)) => message,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn a_request_is_read_as_node_reads_it_and_the_runners_names_are_taken_too() {
        let repository = "0f8fad5b-d9cb-469f-a165-70867728950e";
        assert_eq!(
            request(json!({
                "codeRepositoryId": repository,
                "headBranch": "oneuptime/fix-0f8fad5b",
                "baseBranch": "main",
                "title": "  Fix the checkout  ",
                "description": "Guards a null cart.",
                "runnerVerificationStatus": "Passed",
                "runnerVerificationSummary": "Build and tests passed.",
                "changedFiles": ["src/cart.rs"],
            }))
            .ok(),
            Some(FixPullRequestRequest {
                code_repository_id: repository.to_string(),
                head_ref_name: "oneuptime/fix-0f8fad5b".to_string(),
                base_ref_name: "main".to_string(),
                title: "Fix the checkout".to_string(),
                body: "Guards a null cart.".to_string(),
                runner_verification_status: Some("Passed".to_string()),
                runner_verification_summary: Some("Build and tests passed.".to_string()),
                reproduction: None,
                changed_files: vec!["src/cart.rs".to_string()],
            })
        );
        // A worker that wants no reviews asked for says so.
        assert_eq!(
            request(json!({
                "codeRepositoryId": repository,
                "headRefName": "oneuptime/fix-0f8fad5b",
                "baseRefName": "main",
                "title": "Fix",
                "changedFiles": ["src/cart.rs"],
                "requestCodeOwnersReview": false,
            }))
            .map(|request| request.changed_files)
            .ok(),
            Some(Vec::new())
        );
        // A word this server does not know is left out, not refused.
        assert_eq!(
            request(json!({
                "codeRepositoryId": repository,
                "headRefName": "oneuptime/fix-0f8fad5b",
                "baseRefName": "main",
                "title": "Fix",
                "runnerVerificationStatus": "Flaky",
            }))
            .ok()
            .and_then(|request| request.runner_verification_status),
            None
        );
        assert_eq!(
            refusal(request(json!({ "codeRepositoryId": "repo-1" }))),
            NO_REPOSITORY_MESSAGE
        );
        assert_eq!(
            refusal(request(
                json!({ "codeRepositoryId": repository, "baseRefName": "main" })
            )),
            "The request names no headRefName. Send the name of the branch."
        );
        assert_eq!(
            refusal(request(json!({
                "codeRepositoryId": repository,
                "headRefName": "fix..it",
                "baseRefName": "main",
            }))),
            "The headRefName is not a branch name Git takes. Send one without spaces, \"..\" or the characters Git refuses."
        );
        assert_eq!(
            refusal(request(json!({
                "codeRepositoryId": repository,
                "headRefName": "fix",
                "baseRefName": "main",
                "title": "   ",
            }))),
            NO_TITLE_MESSAGE
        );
    }

    #[test]
    fn git_refuses_these_branch_names() {
        for name in [
            "-x", "/x", "x/", "x.", "x.lock", "a..b", "a//b", "a@{b", "a\\b", "@", "a~b", "a^b",
            "a:b", "a?b", "a*b", "a[b", "a b", "a\tb", "a\u{7f}b",
        ] {
            assert!(!is_git_branch_name(name), "{name:?}");
        }
        assert!(!is_git_branch_name(&"b".repeat(256)));
        for name in [
            "main",
            "oneuptime/fix-0f8fad5b",
            "release-1.2",
            "a@b",
            &"b".repeat(255),
        ] {
            assert!(is_git_branch_name(name), "{name:?}");
        }
    }

    #[test]
    fn a_branch_is_the_runs_when_it_ends_with_the_first_eight_characters_of_its_id() {
        let run = "0F8FAD5B-d9cb-469f-a165-70867728950e";
        assert!(is_branch_of_run("oneuptime/fix-0f8fad5b", run));
        assert!(is_branch_of_run("oneuptime-issue-12-0F8FAD5B", run));
        assert!(!is_branch_of_run("oneuptime/fix-0f8fad5b-d9c", run));
        assert!(!is_branch_of_run("main", run));
        assert!(!is_branch_of_run("x0f8fad5", "0f8fad5"));
    }

    #[test]
    fn a_long_description_is_cut_saying_so() {
        let short = "a".repeat(MAX_PULL_REQUEST_BODY_LENGTH);
        assert_eq!(truncate_body(&short), short);
        let cut = truncate_body(&"a".repeat(MAX_PULL_REQUEST_BODY_LENGTH + 1));
        assert_eq!(cut.chars().count(), MAX_PULL_REQUEST_BODY_LENGTH);
        assert!(cut.ends_with(BODY_TRUNCATION_NOTICE));
    }

    #[test]
    fn a_host_this_server_cannot_open_on_yet_is_named() {
        assert_eq!(
            host_not_served_message(CodeRepositoryType::GitLab),
            "This OneUptime server cannot open a merge request on GitLab yet, so it opened none and recorded none for this task."
        );
        assert_eq!(
            host_not_served_message(CodeRepositoryType::Forgejo),
            "This OneUptime server cannot open a pull request on Forgejo yet, so it opened none and recorded none for this task."
        );
    }

    #[tokio::test]
    async fn open_on_code_host_retries_429_and_503_without_duplicating_prs_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use std::collections::{BTreeMap, VecDeque};
        use std::sync::atomic::{AtomicUsize, Ordering};

        use async_trait::async_trait;
        use ou_code_host::hosts::http::{
            CodeHostHttpMethod, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
        };
        use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
        use parking_lot::Mutex;

        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let db = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));

        let project_id = Uuid::new_v4();
        let conn_id = Uuid::new_v4();
        let repo_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
               VALUES ($1, 1, 'RetryPR', $2, TRUE)"#,
        )
        .bind(project_id)
        .bind(format!("retry-pr-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        let conn_table =
            find_table("CodeRepositoryConnection").ok_or("CodeRepositoryConnection missing")?;
        db.create(
            conn_table,
            json!({
                "_id": conn_id.to_string(),
                "projectId": project_id.to_string(),
                "provider": "GitLab",
                "hostUrl": "https://gitlab.example.test",
                "accountLogin": "oneuptime-bot",
                "credentials": json!({"token": "glpat-retry", "username": "oneuptime-bot"}).to_string(),
                "isReachableFromServer": true
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
        sqlx::query(
            r#"INSERT INTO "CodeRepository" (
                   "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
                   "organizationName", "repositoryName", "mainBranchName",
                   "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId"
               ) VALUES ($1, 1, $2, 'api', 'api', 'GitLab', 'acme', 'api', 'main', $3, 'https://gitlab.example.test/acme/api', '42')"#,
        )
        .bind(repo_id)
        .bind(project_id)
        .bind(conn_id)
        .execute(&pool)
        .await?;

        #[derive(Debug)]
        struct ScriptedTransport {
            posts: AtomicUsize,
            gets: AtomicUsize,
            post_answers: Mutex<VecDeque<Result<CodeHostHttpResponse, CodeHostHttpError>>>,
            get_answers: Mutex<VecDeque<Result<CodeHostHttpResponse, CodeHostHttpError>>>,
        }

        #[async_trait]
        impl CodeHostTransport for ScriptedTransport {
            async fn send(
                &self,
                request: CodeHostHttpRequest,
            ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
                match request.method {
                    CodeHostHttpMethod::Post => {
                        self.posts.fetch_add(1, Ordering::SeqCst);
                        self.post_answers.lock().pop_front().unwrap_or_else(|| {
                            Ok(CodeHostHttpResponse::new(500, "{}".into(), BTreeMap::new()))
                        })
                    }
                    CodeHostHttpMethod::Get => {
                        self.gets.fetch_add(1, Ordering::SeqCst);
                        self.get_answers.lock().pop_front().unwrap_or_else(|| {
                            Ok(CodeHostHttpResponse::new(200, "[]".into(), BTreeMap::new()))
                        })
                    }
                    _ => Ok(CodeHostHttpResponse::new(200, "{}".into(), BTreeMap::new())),
                }
            }
        }

        let repo_record = CodeFixRepositoryRecord {
            id: repo_id.to_string(),
            project_id: project_id.to_string(),
            name: "api".to_string(),
            organization_name: "acme".to_string(),
            repository_name: "api".to_string(),
            main_branch_name: "main".to_string(),
            repository_hosted_at: "GitLab".to_string(),
            github_app_installation_id: None,
            gitlab_project_id: Some("42".to_string()),
            max_open_fix_pull_requests: None,
            setup_command: None,
            build_command: None,
            test_command: None,
            secret_token: None,
            repository_url: Some("https://gitlab.example.test/acme/api".to_string()),
            connection_provider: Some("GitLab".to_string()),
            connection_host_url: Some("https://gitlab.example.test".to_string()),
            connection_credentials: None,
        };
        let req = FixPullRequestRequest {
            code_repository_id: repo_id.to_string(),
            head_ref_name: "oneuptime-task-1-deadbeef".to_string(),
            base_ref_name: "main".to_string(),
            title: "Fix bug".to_string(),
            body: "Details".to_string(),
            runner_verification_status: None,
            runner_verification_summary: None,
            reproduction: None,
            changed_files: Vec::new(),
        };

        // 1. 429 with Retry-After: 0 -> checks existing open MR (empty), retries POST, succeeds!
        let mut h429 = BTreeMap::new();
        h429.insert("retry-after".to_string(), "0".to_string());
        let transport1 = Arc::new(ScriptedTransport {
            posts: AtomicUsize::new(0),
            gets: AtomicUsize::new(0),
            post_answers: Mutex::new(VecDeque::from([
                Ok(CodeHostHttpResponse::new(429, "{}".into(), h429)),
                Ok(CodeHostHttpResponse::new(
                    201,
                    json!({"id": 900, "iid": 77, "web_url": "https://gitlab.example.test/acme/api/-/merge_requests/77"}).to_string(),
                    BTreeMap::new(),
                )),
            ])),
            get_answers: Mutex::new(VecDeque::from([Ok(CodeHostHttpResponse::new(
                200,
                "[]".into(),
                BTreeMap::new(),
            ))])),
        });
        let hosts1 = CodeHosts::new(Arc::clone(&db), transport1.clone());
        let opened1 = open_on_code_host(&hosts1, CodeRepositoryType::GitLab, &repo_record, &req)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(opened1.pull_request.number, 77);
        assert!(opened1.pull_request.is_new);
        assert_eq!(transport1.posts.load(Ordering::SeqCst), 2);
        assert!(transport1.gets.load(Ordering::SeqCst) >= 1);

        // 2. 503 with Retry-After: 0 where the MR WAS created -> pre-retry GET finds it,
        //    so no duplicate POST is sent!
        let mut h503 = BTreeMap::new();
        h503.insert("retry-after".to_string(), "0".to_string());
        let transport2 = Arc::new(ScriptedTransport {
            posts: AtomicUsize::new(0),
            gets: AtomicUsize::new(0),
            post_answers: Mutex::new(VecDeque::from([Ok(CodeHostHttpResponse::new(
                503,
                "{}".into(),
                h503,
            ))])),
            get_answers: Mutex::new(VecDeque::from([Ok(CodeHostHttpResponse::new(
                200,
                json!([{
                    "id": 901,
                    "iid": 78,
                    "state": "opened",
                    "source_project_id": 42,
                    "target_project_id": 42,
                    "source_branch": "oneuptime-task-1-deadbeef",
                    "target_branch": "main",
                    "web_url": "https://gitlab.example.test/acme/api/-/merge_requests/78"
                }])
                .to_string(),
                BTreeMap::new(),
            ))])),
        });
        let hosts2 = CodeHosts::new(Arc::clone(&db), transport2.clone());
        let opened2 = open_on_code_host(&hosts2, CodeRepositoryType::GitLab, &repo_record, &req)
            .await
            .map_err(|e| e.to_string())?;
        assert_eq!(opened2.pull_request.number, 78);
        assert!(!opened2.pull_request.is_new);
        assert_eq!(transport2.posts.load(Ordering::SeqCst), 1);
        Ok(())
    }
}
