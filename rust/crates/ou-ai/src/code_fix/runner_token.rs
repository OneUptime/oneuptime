//! WHAT A RUNNER IS HANDED TO WORK IN A REPOSITORY (Node's `CodeHostRunnerToken`, and the
//! GitHub branch of `AIAgentDataAPI`'s `get-repository-token`).
//!
//! A GitHub repository's token is minted for one run from the GitHub App, for that one
//! repository, and does no more than the run needs ([`github_token_scope`]).
//!
//! A GitLab, Forgejo, Gitea or Git repository is reached through its connection, so a
//! Runner is handed a token for it, with where to use it, only when it may work in the
//! repository (the route has asked) and can (the hosts it says it supports), and only while:
//!
//! - the connection is the repository's project's and was not refused;
//! - the Runner can reach the server: a server only a private network reaches goes to one of
//!   the project's own Runners, never a global one;
//! - the server still takes the token, when OneUptime can ask it (a token that expired is
//!   caught here, with what to do, before the Runner clones anything - and the repository
//!   shows as not connected).
//!
//! Which token (issues #8912 and #8916):
//!
//! - a Runner that has OneUptime open its pull requests, on a host OneUptime's server
//!   reaches, never needs the host's API: OneUptime opens the pull or merge request itself,
//!   with the connection's token, which stays on the server (`serverOpensPullRequest`);
//! - so on GitLab it is handed a project access token OneUptime makes for the run alone
//!   instead of the connection's own ([`ou_code_host::minted_tokens`]). Where GitLab makes
//!   none for this repository, its own Runner is handed the connection's token, as before;
//! - Forgejo, Gitea and Git make no narrower token from the one OneUptime holds, so their
//!   Runner is still handed the connection's - and opens its pull request with it itself
//!   where OneUptime's server does not reach the host.
//!
//! Where global Runners never hold a connection's own token - OneUptime Cloud, or a
//! self-hosted multi-tenant install with the rule on - a global Runner is handed only the
//! token made for its run: GitLab's, never the connection's.

use std::fmt;

use chrono::{DateTime, Duration, Utc};
use ou_code_host::connections::{
    mark_accepted, mark_refused, read_connection, read_credentials,
    CodeRepositoryConnectionCredentials,
};
use ou_code_host::hosts::address::{encode_path, trim_trailing_slashes};
use ou_code_host::hosts::forgejo::ForgejoApi;
use ou_code_host::hosts::gitlab::GitLabApi;
use ou_code_host::hosts::http::{CodeHostHttpError, CodeHostTransport};
use ou_code_host::hosts::smart_http::GitSmartHttp;
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::minted_tokens::{is_refusal_holding, MintError, MintOutcome, MintRepository};
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{InteractionProps, PgRow};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

use crate::code_fix::pull_request_opener::CodeHosts;
use crate::code_task::access::{
    not_reachable_message, summarize, table, text_at, uuid_at, ConnectionState,
};
use crate::code_task::gate::CODE_TASK_REPOSITORY_NEEDS_OWN_RUNNER_MESSAGE;
use crate::code_task::runner::{
    parse_release, GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL,
    GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL,
};
use crate::AiError;

/// The job that revokes, every minute, the tokens made for runs that no longer need them
/// (`AIAgent:RevokeMintedRepositoryTokens`, `RevokeMintedRepositoryTokens.ts`).
pub const REVOKE_MINTED_TOKENS_JOB_NAME: &str = "AIAgent:RevokeMintedRepositoryTokens";

/// What a Runner pushing with a token OneUptime made signs in to GitLab as
/// (`MINTED_TOKEN_GIT_USERNAME`).
pub const MINTED_TOKEN_GIT_USERNAME: &str = "oauth2";

/// How long a connection's own token is said to be good for, which does not end on its own:
/// the run's hour, as GitHub's is (`CONNECTION_TOKEN_SAID_GOOD_FOR_MS`).
const CONNECTION_TOKEN_SAID_GOOD_FOR_MINUTES: i64 = 60;

/// What a Runner says it can do when it has OneUptime open its pull requests
/// (`RunnerCodeFixCapability.ServerOpensPullRequests`).
pub const SERVER_OPENS_PULL_REQUESTS_CAPABILITY: &str = "serverOpensPullRequests";

/// The field a Runner names the hosts it supports in (`RUNNER_SUPPORTED_CODE_HOSTS_FIELD`).
pub const SUPPORTED_CODE_HOSTS_FIELD: &str = "supportedCodeHosts";

/// The field a Runner names what it can do in (`RUNNER_CODE_FIX_CAPABILITIES_FIELD`).
pub const CODE_FIX_CAPABILITIES_FIELD: &str = "codeFixCapabilities";

/// The release a development, test or pre-release build is (`DEVELOPMENT_VERSION`).
const DEVELOPMENT_VERSION: (u64, u64, u64) = (1, 0, 0);

/// What a Runner is told to update to: the release this OneUptime runs, by its number,
/// never "the latest version", which can be newer than a self-hosted OneUptime
/// (`getRunnerUpdateTarget`, #13275).
pub fn runner_update_target(server_version: Option<&str>) -> String {
    match server_version.and_then(parse_release) {
        Some((version, false)) if version != DEVELOPMENT_VERSION => format!(
            "OneUptime {}.{}.{}, the release this OneUptime runs",
            version.0, version.1, version.2
        ),
        _ => "the latest release".to_string(),
    }
}

/// What a Runner older than a code host is told (`RUNNER_TOO_OLD_FOR_CODE_HOST_MESSAGE`).
pub fn runner_too_old_for_code_host_message(host: &str, server_version: Option<&str>) -> String {
    format!(
        "This Runner is older than {host} repositories in Code. To work in this repository, update it to {}.",
        runner_update_target(server_version)
    )
}

/// What a global Runner too old to push with a short-lived GitLab token is told
/// (`getGlobalRunnerTooOldForGitLabRefusal`).
pub fn global_runner_too_old_for_gitlab_refusal(server_version: Option<&str>) -> String {
    format!(
        "This global Runner is older than the short-lived tokens AI pushes to GitLab with. AI works in this repository on a global Runner of {}, or on one of your own Runners.",
        runner_update_target(server_version)
    )
}

/// What a global Runner is told when GitLab could not be asked for its run's token just
/// now (`GITLAB_TOKEN_UNAVAILABLE_MESSAGE`).
pub fn gitlab_token_unavailable_message(reason: &str) -> String {
    format!(
        "OneUptime could not ask GitLab for the short-lived token this fix pushes with ({reason}). Try again in a few minutes."
    )
}

/// The hosts a Runner says it supports, as it sends them: none from a Runner older than
/// them (`readSupportedCodeHosts`).
pub fn read_supported_code_hosts(raw: Option<&Value>) -> Vec<CodeRepositoryType> {
    raw.and_then(Value::as_array)
        .map(|hosts| {
            hosts
                .iter()
                .filter_map(Value::as_str)
                .filter_map(CodeRepositoryType::from_known)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether a Runner says it has OneUptime open its pull requests
/// (`RunnerCodeFixCapabilityUtil.has(..., ServerOpensPullRequests)`).
pub fn opens_pull_requests_through_server(body: &Map<String, Value>) -> bool {
    body.get(CODE_FIX_CAPABILITIES_FIELD)
        .and_then(Value::as_array)
        .is_some_and(|capabilities| {
            capabilities.iter().any(|capability| {
                capability.as_str() == Some(SERVER_OPENS_PULL_REQUESTS_CAPABILITY)
            })
        })
}

/// What a GitHub repository's token may do, and whether OneUptime opens the run's pull
/// request (`GitHubRunnerTokenScope`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubTokenScope {
    /// The token's permissions, as GitHub names them.
    pub permissions: Vec<(&'static str, &'static str)>,
    /// Whether OneUptime opens the run's pull request.
    pub server_opens_pull_request: bool,
}

/// What a GitHub repository's token for a Runner may do - for the one repository it is
/// minted for, and never more than the run needs (`getGitHubRunnerTokenScope`):
///
/// - a review changes nothing: it clones the repository and posts its review through
///   OneUptime, so it reads;
/// - a Runner that has OneUptime open its pull requests pushes its branch and nothing more;
/// - an older Runner opens its pull request with the token, as it always did.
///
/// `metadata: read` for every one: GitHub requires it of an installation token.
pub fn github_token_scope(
    code_fix_task_type: Option<&str>,
    opens_pull_requests_through_server: bool,
) -> GitHubTokenScope {
    if CodeFixTaskType::from_database_value(code_fix_task_type)
        == CodeFixTaskType::GitHubPullRequestReview
    {
        return GitHubTokenScope {
            permissions: vec![("contents", "read"), ("metadata", "read")],
            server_opens_pull_request: false,
        };
    }
    if opens_pull_requests_through_server {
        return GitHubTokenScope {
            permissions: vec![("contents", "write"), ("metadata", "read")],
            server_opens_pull_request: true,
        };
    }
    GitHubTokenScope {
        permissions: vec![
            ("contents", "write"),
            ("pull_requests", "write"),
            ("metadata", "read"),
        ],
        server_opens_pull_request: false,
    }
}

/// What the route has decided before asking (`CodeHostRunnerToken.decide`'s data).
#[derive(Debug, Clone)]
pub struct RunnerTokenRequest {
    /// The repository, of the run's project.
    pub repository_id: Uuid,
    /// The worker asking: whom a token made for the run is recorded as handed to.
    pub worker_id: Option<Uuid>,
    /// Whether the worker is a global Runner.
    pub is_global_runner: bool,
    /// Whether global Runners never hold a connection's own token here.
    pub keeps_connection_tokens_off_global_runners: bool,
    /// The hosts the Runner says it supports.
    pub supported_code_hosts: Vec<CodeRepositoryType>,
    /// Whether the Runner has OneUptime open its pull requests.
    pub opens_pull_requests_through_server: bool,
    /// The run the token is for, which the worker holds.
    pub run_id: Option<Uuid>,
    /// Now.
    pub now: DateTime<Utc>,
}

/// What the Runner is handed (`CodeHostRunnerGrant`). The token is never printed.
#[derive(Clone, PartialEq)]
pub struct CodeHostRunnerGrant {
    /// The token.
    pub token: String,
    /// When the Runner should treat the token as ended.
    pub expires_at: DateTime<Utc>,
    /// What Git clones and pushes: the repository's HTTPS address.
    pub clone_url: String,
    /// The repository's owner.
    pub organization_name: String,
    /// The repository's name.
    pub repository_name: String,
    /// Where the Git server is, how Git signs in to it, and where its API opens pull and
    /// merge requests (`CodeHostRunnerInfo`).
    pub code_host: Value,
    /// Whether OneUptime opens the run's pull (or merge) request, which the Runner then
    /// asks for instead of opening it with the token.
    pub server_opens_pull_request: bool,
    /// Whether the token is one OneUptime made for this run (GitLab's).
    pub is_minted_for_run: bool,
}

impl fmt::Debug for CodeHostRunnerGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeHostRunnerGrant")
            .field("expires_at", &self.expires_at)
            .field("clone_url", &self.clone_url)
            .field("organization_name", &self.organization_name)
            .field("repository_name", &self.repository_name)
            .field("code_host", &self.code_host)
            .field("server_opens_pull_request", &self.server_opens_pull_request)
            .field("is_minted_for_run", &self.is_minted_for_run)
            .finish_non_exhaustive()
    }
}

impl CodeHostRunnerGrant {
    /// What the route answers with it.
    pub fn to_json(&self) -> Value {
        json!({
            "token": self.token,
            "expiresAt": self.expires_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "repositoryUrl": self.clone_url,
            "organizationName": self.organization_name,
            "repositoryName": self.repository_name,
            "codeHost": self.code_host,
            // Said either way: a Runner that reads it as Node's did (`=== true`) and one
            // that reads a missing field otherwise both read it right.
            "serverOpensPullRequest": self.server_opens_pull_request,
        })
    }
}

/// Whether the Runner gets a token, and which (`CodeHostRunnerDecision`).
#[derive(Debug, Clone, PartialEq)]
pub enum RunnerTokenDecision {
    /// The token, with what to use it with.
    Grant(Box<CodeHostRunnerGrant>),
    /// Why it gets none, in words a person can act on.
    Refusal(String),
}

/// The repository columns the decision reads.
const REPOSITORY_COLUMNS: [&str; 10] = [
    "_id",
    "projectId",
    "repositoryHostedAt",
    "organizationName",
    "repositoryName",
    "repositoryUrl",
    "gitLabProjectId",
    "gitHubAppInstallationId",
    "codeRepositoryConnectionId",
    "mintedTokenRefusedAt",
];

/// Why a global Runner stays out of a repository (`GlobalRunnerKeptOffReason`), as a
/// refusal: every Forgejo, Gitea and Git repository, and a GitLab repository GitLab refused
/// to make a token for (`getGlobalRunnerKeptOffReason`, `getGlobalRunnerKeptOffRefusal`).
fn kept_off_refusal(
    kind: CodeRepositoryType,
    minted_token_refused_at: Option<DateTime<Utc>>,
) -> Option<&'static str> {
    match kind {
        CodeRepositoryType::GitHub => None,
        CodeRepositoryType::GitLab => {
            minted_token_refused_at.map(|_| GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL)
        }
        CodeRepositoryType::Forgejo | CodeRepositoryType::Git => {
            Some(GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL)
        }
    }
}

/// A Git repository's page: its address without `.git` (`CodeHostAccess.getGitWebUrl`).
fn git_web_url(repository_url: &str) -> Option<String> {
    if repository_url.is_empty() {
        return None;
    }
    let cut = repository_url.len().saturating_sub(4);
    match repository_url.get(cut..) {
        Some(suffix) if suffix.eq_ignore_ascii_case(".git") => {
            Some(repository_url[..cut].to_string())
        }
        _ => Some(repository_url.to_string()),
    }
}

/// The path of the API every token-connected host is read through, under its address
/// (`CODE_HOST_API_PATHS`).
fn api_path(kind: CodeRepositoryType) -> Option<&'static str> {
    match kind {
        CodeRepositoryType::GitLab => Some("/api/v4"),
        CodeRepositoryType::Forgejo => Some("/api/v1"),
        CodeRepositoryType::GitHub | CodeRepositoryType::Git => None,
    }
}

/// One cheap request that the server answers only for a token it takes (`checkToken`).
async fn check_token(
    kind: CodeRepositoryType,
    host_url: &str,
    clone_url: &str,
    credentials: &CodeRepositoryConnectionCredentials,
    transport: Arc<dyn CodeHostTransport>,
) -> Result<(), CodeHostHttpError> {
    match kind {
        CodeRepositoryType::GitLab => GitLabApi::new(host_url, &credentials.token, transport)
            .get_account()
            .await
            .map(|_| ()),
        CodeRepositoryType::Forgejo => {
            ForgejoApi::new(host_url, &credentials.token, transport, None)
                .get_account()
                .await
                .map(|_| ())
        }
        CodeRepositoryType::Git => GitSmartHttp::new(
            clone_url,
            &credentials.username,
            &credentials.token,
            transport,
        )
        .get_refs()
        .await
        .map(|_| ()),
        CodeRepositoryType::GitHub => Ok(()),
    }
}

fn moment(row: &PgRow, key: &str) -> Option<DateTime<Utc>> {
    text_at(row, key)
        .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
        .map(|at| at.with_timezone(&Utc))
}

impl CodeHosts {
    /// Whether the Runner gets a token for the repository, and which, with what
    /// (`CodeHostRunnerToken.decide`). The route has already decided the worker may work in
    /// the repository, that the repository is its run's project's, and which run the token
    /// is for.
    pub async fn decide_runner_token(
        &self,
        request: &RunnerTokenRequest,
    ) -> Result<RunnerTokenDecision, AiError> {
        let found = self
            .db()
            .find_by(
                table("CodeRepository")?,
                [("_id".to_string(), json!(request.repository_id.to_string()))]
                    .into_iter()
                    .collect(),
                Some(
                    &REPOSITORY_COLUMNS
                        .iter()
                        .map(|column| ((*column).to_string(), json!(true)))
                        .collect(),
                ),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let Some(repository) = found.rows.into_iter().next() else {
            return Ok(RunnerTokenDecision::Refusal(not_reachable_message(None)));
        };
        let kind = CodeRepositoryType::read(text_at(&repository, "repositoryHostedAt").as_deref());
        let minted_token_refused_at = moment(&repository, "mintedTokenRefusedAt");
        let keeps_off =
            request.is_global_runner && request.keeps_connection_tokens_off_global_runners;
        let server_version = self.server_version();

        // Asked before the connection is read: where global Runners never hold a
        // connection's own token, a Forgejo, Gitea or Git repository's is never even looked
        // up for one, and a GitLab repository's only for a global Runner that pushes with
        // the token made for its run.
        if keeps_off {
            if let Some(refusal) = kept_off_refusal(kind, minted_token_refused_at) {
                return Ok(RunnerTokenDecision::Refusal(refusal.to_string()));
            }
            if kind == CodeRepositoryType::GitLab
                && (!request.opens_pull_requests_through_server || request.run_id.is_none())
            {
                return Ok(RunnerTokenDecision::Refusal(
                    global_runner_too_old_for_gitlab_refusal(server_version),
                ));
            }
        }

        if !request.supported_code_hosts.contains(&kind) {
            return Ok(RunnerTokenDecision::Refusal(
                runner_too_old_for_code_host_message(kind.as_str(), server_version),
            ));
        }

        let (Some(project_id), Some(connection_id)) = (
            uuid_at(&repository, "projectId"),
            uuid_at(&repository, "codeRepositoryConnectionId"),
        ) else {
            return Ok(RunnerTokenDecision::Refusal(not_reachable_message(None)));
        };
        let connection = read_connection(self.db(), project_id, connection_id).await?;
        let summary = summarize(&repository, project_id, None, connection.as_ref());
        let (Some(mut connection), ConnectionState::Connected) = (connection, summary.state) else {
            return Ok(RunnerTokenDecision::Refusal(not_reachable_message(Some(
                &summary,
            ))));
        };
        let Some(credentials) = read_credentials(connection.credentials.as_deref()) else {
            return Ok(RunnerTokenDecision::Refusal(not_reachable_message(Some(
                &summary,
            ))));
        };
        let refused_summary = {
            let mut refused = summary.clone();
            refused.state = ConnectionState::TokenRefused;
            refused
        };

        let is_reachable_from_server = connection.is_reachable_from_server != Some(false);
        if !is_reachable_from_server && request.is_global_runner {
            return Ok(RunnerTokenDecision::Refusal(
                CODE_TASK_REPOSITORY_NEEDS_OWN_RUNNER_MESSAGE.to_string(),
            ));
        }

        let host_url = connection.host_url.clone().unwrap_or_default();
        let organization_name = text_at(&repository, "organizationName").unwrap_or_default();
        let repository_name = text_at(&repository, "repositoryName").unwrap_or_default();
        let repository_url = text_at(&repository, "repositoryUrl").unwrap_or_default();

        // What Git clones: a Git repository's own address; for GitLab and Forgejo, the
        // repository's page with .git, as their clone addresses are.
        let clone_url = if kind == CodeRepositoryType::Git {
            repository_url.clone()
        } else if !repository_url.is_empty() {
            format!("{}.git", trim_trailing_slashes(&repository_url))
        } else {
            format!(
                "{host_url}/{}.git",
                encode_path(&format!("{organization_name}/{repository_name}"))
            )
        };
        if clone_url.is_empty() || host_url.is_empty() {
            return Ok(RunnerTokenDecision::Refusal(not_reachable_message(None)));
        }

        // Ask the server whether it still takes the token, where OneUptime may: an expired
        // token fails here, with what to do, rather than in the middle of a clone on the
        // Runner. A server that cannot be asked right now is left to the Runner.
        if is_reachable_from_server {
            match check_token(
                kind,
                &host_url,
                &clone_url,
                &credentials,
                Arc::clone(self.transport()),
            )
            .await
            {
                Ok(()) => mark_accepted(self.db(), &mut connection).await,
                Err(error) if error.is_credential_refusal() => {
                    mark_refused(self.db(), &mut connection).await;
                    return Ok(RunnerTokenDecision::Refusal(not_reachable_message(Some(
                        &refused_summary,
                    ))));
                }
                Err(error) => tracing::debug!(
                    "Could not check repository {}'s access token before handing it to a Runner; the Runner will find out: {error}",
                    request.repository_id
                ),
            }
        }

        // OneUptime opens the pull (or merge) request where its server reaches the host and
        // the Runner asks it to: the Runner then needs no API.
        let server_opens_pull_request = request.opens_pull_requests_through_server
            && is_reachable_from_server
            && kind.has_pull_requests();

        let mut token = credentials.token.clone();
        let mut username = Some(credentials.username.clone())
            .filter(|username| !username.is_empty())
            .or_else(|| {
                connection
                    .account_login
                    .clone()
                    .filter(|login| !login.is_empty())
            })
            .unwrap_or_else(|| MINTED_TOKEN_GIT_USERNAME.to_string());
        let mut expires_at =
            request.now + Duration::minutes(CONNECTION_TOKEN_SAID_GOOD_FOR_MINUTES);
        let mut is_minted_for_run = false;

        // GitLab: a token made for the run, on the one project, that can push and nothing
        // more - asked for wherever OneUptime opens the merge request, unless GitLab
        // refused this repository lately (its own Runner asks again once the refusal is
        // old; a global Runner that is never handed the connection's token waits for the
        // connection's token to be replaced).
        if let (CodeRepositoryType::GitLab, true, Some(run_id), Some(worker_id)) = (
            kind,
            server_opens_pull_request,
            request.run_id,
            request.worker_id,
        ) {
            if keeps_off || !is_refusal_holding(minted_token_refused_at, request.now) {
                let mint_repository = MintRepository {
                    id: request.repository_id,
                    project_id,
                    gitlab_project_id: text_at(&repository, "gitLabProjectId"),
                    organization_name: Some(organization_name.clone()),
                    repository_name: Some(repository_name.clone()),
                    minted_token_refused_at,
                };
                let outcome = self
                    .minted_tokens()
                    .mint_for_run(
                        &mint_repository,
                        &connection,
                        run_id,
                        worker_id,
                        request.now,
                    )
                    .await;
                match outcome {
                    Err(MintError::CredentialRefused(_)) => {
                        mark_refused(self.db(), &mut connection).await;
                        return Ok(RunnerTokenDecision::Refusal(not_reachable_message(Some(
                            &refused_summary,
                        ))));
                    }
                    Err(MintError::Database(error)) => return Err(error.into()),
                    Ok(MintOutcome::Minted(minted)) => {
                        token = minted.token;
                        username = MINTED_TOKEN_GIT_USERNAME.to_string();
                        expires_at = minted.expires_at;
                        is_minted_for_run = true;
                    }
                    Ok(MintOutcome::Refused(reason)) if keeps_off => {
                        return Ok(RunnerTokenDecision::Refusal(format!(
                            "{GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL} GitLab said: {reason}"
                        )));
                    }
                    Ok(MintOutcome::Unavailable(reason)) if keeps_off => {
                        return Ok(RunnerTokenDecision::Refusal(
                            gitlab_token_unavailable_message(&reason),
                        ));
                    }
                    Ok(MintOutcome::Refused(reason) | MintOutcome::Unavailable(reason)) => {
                        tracing::debug!(
                            "GitLab made no short-lived token for repository {} ({reason}); its Runner is handed the connection's token.",
                            request.repository_id
                        );
                    }
                }
            }
        }

        // Never the connection's own token to a global Runner where they are kept off: only
        // a token made for its run gets this far for one.
        if keeps_off && !is_minted_for_run {
            return Ok(RunnerTokenDecision::Refusal(
                GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL.to_string(),
            ));
        }

        let web_url = if kind == CodeRepositoryType::Git {
            git_web_url(&repository_url)
        } else if repository_url.is_empty() {
            Some(format!("{host_url}/{organization_name}/{repository_name}"))
        } else {
            Some(repository_url.clone())
        };
        let code_host = json!({
            "type": kind.as_str(),
            "hostUrl": host_url,
            "apiUrl": api_path(kind).map(|path| format!("{host_url}{path}")),
            "webUrl": web_url,
            "username": username,
            "projectId": if kind == CodeRepositoryType::GitLab {
                text_at(&repository, "gitLabProjectId").filter(|id| !id.is_empty())
            } else {
                None
            },
            "hasPullRequests": kind.has_pull_requests(),
            // A global Runner reaches a private network only where the server does: on a
            // self-hosted OneUptime, never on OneUptime Cloud.
            "isPrivateNetworkAllowed": !request.is_global_runner || !self.blocks_private_addresses(),
        });
        Ok(RunnerTokenDecision::Grant(Box::new(CodeHostRunnerGrant {
            token,
            expires_at,
            clone_url,
            organization_name,
            repository_name,
            code_host,
            server_opens_pull_request,
            is_minted_for_run,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_runner_is_told_to_update_to_the_release_this_oneuptime_runs() {
        assert_eq!(
            runner_update_target(Some("18.8.0")),
            "OneUptime 18.8.0, the release this OneUptime runs"
        );
        assert_eq!(
            runner_update_target(Some("v18.8.0")),
            "OneUptime 18.8.0, the release this OneUptime runs"
        );
        for version in [
            None,
            Some(""),
            Some("1.0.0"),
            Some("18.8.0-beta"),
            Some("dev"),
        ] {
            assert_eq!(runner_update_target(version), "the latest release");
        }
        assert_eq!(
            runner_too_old_for_code_host_message("GitLab", Some("18.8.0")),
            "This Runner is older than GitLab repositories in Code. To work in this repository, update it to OneUptime 18.8.0, the release this OneUptime runs."
        );
    }

    #[test]
    fn a_github_token_does_no_more_than_the_run_needs() {
        let review = github_token_scope(Some("GitHubPullRequestReview"), true);
        assert_eq!(
            review.permissions,
            vec![("contents", "read"), ("metadata", "read")]
        );
        assert!(!review.server_opens_pull_request);
        let pushes = github_token_scope(Some("FixException"), true);
        assert_eq!(
            pushes.permissions,
            vec![("contents", "write"), ("metadata", "read")]
        );
        assert!(pushes.server_opens_pull_request);
        let opens = github_token_scope(None, false);
        assert_eq!(
            opens.permissions,
            vec![
                ("contents", "write"),
                ("pull_requests", "write"),
                ("metadata", "read")
            ]
        );
        assert!(!opens.server_opens_pull_request);
    }

    #[test]
    fn a_runner_says_the_hosts_it_supports_and_what_it_can_do() {
        assert_eq!(
            read_supported_code_hosts(Some(&json!(["GitLab", "Bitbucket", 3, "Git"]))),
            vec![CodeRepositoryType::GitLab, CodeRepositoryType::Git]
        );
        assert!(read_supported_code_hosts(Some(&json!("GitLab"))).is_empty());
        assert!(read_supported_code_hosts(None).is_empty());
        let body = json!({"codeFixCapabilities": ["keepsPrivateRecordsOutOfPullRequests", "serverOpensPullRequests"]});
        assert!(opens_pull_requests_through_server(
            body.as_object().unwrap_or(&Map::new())
        ));
        assert!(!opens_pull_requests_through_server(&Map::new()));
    }

    #[test]
    fn global_runners_stay_out_of_repositories_reached_with_a_connections_own_token() {
        assert_eq!(kept_off_refusal(CodeRepositoryType::GitHub, None), None);
        assert_eq!(kept_off_refusal(CodeRepositoryType::GitLab, None), None);
        assert_eq!(
            kept_off_refusal(CodeRepositoryType::GitLab, Some(Utc::now())),
            Some(GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL)
        );
        for kind in [CodeRepositoryType::Forgejo, CodeRepositoryType::Git] {
            assert_eq!(
                kept_off_refusal(kind, None),
                Some(GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL)
            );
        }
    }

    #[test]
    fn a_git_repositorys_page_is_its_address_without_git() {
        assert_eq!(
            git_web_url("https://git.example.com/team/app.git"),
            Some("https://git.example.com/team/app".to_string())
        );
        assert_eq!(
            git_web_url("https://git.example.com/team/app.GIT"),
            Some("https://git.example.com/team/app".to_string())
        );
        assert_eq!(
            git_web_url("https://git.example.com/team/app"),
            Some("https://git.example.com/team/app".to_string())
        );
        assert_eq!(git_web_url(""), None);
    }

    #[test]
    fn a_grant_is_answered_without_printing_its_token() {
        let grant = CodeHostRunnerGrant {
            token: "glpat-handed-token".to_string(),
            expires_at: Utc::now(),
            clone_url: "https://gitlab.example.com/acme/api.git".to_string(),
            organization_name: "acme".to_string(),
            repository_name: "api".to_string(),
            code_host: json!({"type": "GitLab"}),
            server_opens_pull_request: false,
            is_minted_for_run: false,
        };
        assert!(!format!("{grant:?}").contains("glpat-handed-token"));
        let answer = grant.to_json();
        assert_eq!(answer["token"], "glpat-handed-token");
        assert_eq!(answer["serverOpensPullRequest"], false);
        let opened = CodeHostRunnerGrant {
            server_opens_pull_request: true,
            ..grant
        };
        assert_eq!(opened.to_json()["serverOpensPullRequest"], true);
    }
}

#[cfg(test)]
#[path = "runner_token_tests.rs"]
mod coverage_tests;
