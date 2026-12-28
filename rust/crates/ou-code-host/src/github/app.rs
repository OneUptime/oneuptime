//! What this server asks GitHub as the OneUptime GitHub App (Node's `GitHubUtil` and
//! `GitHubConversation`), with what it never hands out:
//!
//! - the App's JWT, signed RS256 with its private key (`generateAppJWT`);
//! - an installation token for one repository, with only the permissions a call needs
//!   (`getRepositoryAccessToken`), minted for the repository's id when GitHub no longer
//!   knows it by the name OneUptime keeps (`findInstallationRepositoryId`);
//! - with it, a code fix's pull request opened (`openFixPullRequest`), a review posted on a
//!   pull request (`createPullRequestReview`), and an issue or pull request read with its
//!   changed files and comments ([`conversation`]);
//! - a fix pull request's state and CI, read with a token minted for its whole installation
//!   ([`pull_request_sync`]);
//! - a comment posted or edited, and a reaction, in an issue or pull request's conversation
//!   ([`replies`]);
//! - a repository's branches and the text of its files ([`code`]), and people and teams asked
//!   to review a pull request ([`reviewers`]);
//! - what a commit's failing checks said, with the logs of their jobs ([`failing_checks`]).
//!
//! Nothing here answers for GitHub: what GitHub refuses, or does not answer, fails the call
//! with what it said.

use std::fmt;
use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use ou_http_kit::MeasuredRequestExt;
use serde_json::{json, Map, Value};

use crate::hosts::writes::files_moved_message;

pub mod check_runs;
pub mod code;
pub mod code_writer;
pub mod commit_compare;
pub mod commits;
pub mod conversation;
pub mod failing_checks;
pub mod pull_request_lessons;
pub mod pull_request_sync;
pub mod replies;
pub mod reviewers;

/// GitHub's REST API.
pub const GITHUB_API_BASE: &str = "https://api.github.com";

/// The REST API version every request asks for, as Node's `GitHubUtil` does.
pub const GITHUB_API_VERSION: &str = "2022-11-28";

/// How long one request to GitHub may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The most redirects one request follows, each only to the server it asked
/// (`sameServerRedirectsOnly`): GitHub answers a renamed repository's old address so.
const MAX_REDIRECTS: usize = 5;

/// Maximum response body size read from GitHub REST / OAuth endpoints (4 MiB, `#16123`).
pub(crate) const GITHUB_MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// Failure reading a bounded HTTP response body.
#[derive(Debug)]
pub(crate) enum BoundedReadError {
    TooLarge,
    Transport(reqwest::Error),
}

/// Reads an HTTP response body into UTF-8 text while enforcing a strict byte ceiling on both
/// `Content-Length` and streamed chunks so oversized responses cannot exhaust memory (`#16123`).
pub(crate) async fn read_bounded_response_text(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<String, BoundedReadError> {
    if let Some(len) = response.content_length() {
        if len > max_bytes as u64 {
            return Err(BoundedReadError::TooLarge);
        }
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(BoundedReadError::Transport)?
    {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(BoundedReadError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// How long the App's JWT is good for, in seconds: under GitHub's ten minutes, with the
/// minute it is dated back for a clock that runs behind.
const APP_JWT_LIFETIME_SECONDS: i64 = 540;

/// The permissions of the token a fix's pull request is opened with, and a review posted
/// with: the pull requests of the one repository, and its metadata, which GitHub requires
/// of every installation token.
pub const PULL_REQUEST_PERMISSIONS: &[(&str, &str)] =
    &[("pull_requests", "write"), ("metadata", "read")];

/// What a person reads when the App is no longer installed where the repository is
/// (Node's `GitHubInstallationNotFoundError`).
pub const INSTALLATION_NOT_FOUND_MESSAGE: &str = "GitHub App installation not found. The app may have been uninstalled from GitHub. Please reconnect with GitHub to reinstall the app.";

/// What a person reads when GitHub answered a pull request with something that is none
/// (Node's words).
pub const NOT_A_PULL_REQUEST_MESSAGE: &str =
    "GitHub answered with something that is not a pull request.";

/// Why a call to GitHub did not do what it was for, worded for the person who asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitHubAppError {
    /// This server cannot sign as the App: its private key cannot be read.
    Key(String),
    /// The App is no longer installed on the account ([`INSTALLATION_NOT_FOUND_MESSAGE`]).
    InstallationNotFound,
    /// A commit was not made: files it was held to changed since they were read
    /// (`CodeHostFilesMovedError`). Nothing was written.
    FilesMoved {
        /// The files that changed, or every file it was to write when GitHub does not say which.
        file_paths: Vec<String>,
        /// What a person reads.
        message: String,
    },
    /// GitHub was not reached, refused, or answered something other than what was asked.
    Failed(String),
}

impl fmt::Display for GitHubAppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(reason) => write!(
                f,
                "This server cannot sign requests to GitHub as the OneUptime GitHub App: {reason}"
            ),
            Self::InstallationNotFound => f.write_str(INSTALLATION_NOT_FOUND_MESSAGE),
            Self::FilesMoved { message, .. } | Self::Failed(message) => f.write_str(message),
        }
    }
}

impl GitHubAppError {
    /// A commit refused for these files, and why.
    fn files_moved(file_paths: Vec<String>, reason: &str) -> Self {
        Self::FilesMoved {
            message: files_moved_message(&file_paths, reason),
            file_paths,
        }
    }
}

impl std::error::Error for GitHubAppError {}

/// What a fix's pull request is opened from and into (`openFixPullRequest`'s data).
#[derive(Debug, Clone, Copy)]
pub struct FixPullRequest<'a> {
    /// The installation of the App the repository is reached through.
    pub installation_id: &'a str,
    /// The account the repository is in.
    pub organization_name: &'a str,
    /// The repository's name.
    pub repository_name: &'a str,
    /// The branch the fix is to be merged into.
    pub base_branch_name: &'a str,
    /// The branch the fix was pushed to.
    pub head_branch_name: &'a str,
    /// The pull request's title.
    pub title: &'a str,
    /// The pull request's description.
    pub body: &'a str,
}

/// A pull request GitHub opened, or had open for the branch already
/// (`GitHubOpenedFixPullRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedPullRequest {
    /// GitHub's id of the pull request (its number when GitHub answered none).
    pub id: i64,
    /// Its number in the repository.
    pub number: i64,
    /// Where a person reads it.
    pub html_url: String,
    /// Its title, as GitHub answered it.
    pub title: String,
    /// Whether this call opened it: `false` when one was open for the branch already.
    pub is_new: bool,
}

/// One inline comment of a review: on a line of a file as the pull request changes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewComment {
    /// The file's path in the repository.
    pub path: String,
    /// The line, in the file as the pull request leaves it.
    pub line: u64,
    /// What is said of it.
    pub body: String,
}

/// A review posted on a pull request (`createPullRequestReview`'s data).
#[derive(Debug, Clone, Copy)]
pub struct PullRequestReview<'a> {
    /// The installation of the App the repository is reached through.
    pub installation_id: &'a str,
    /// The account the repository is in.
    pub organization_name: &'a str,
    /// The repository's name.
    pub repository_name: &'a str,
    /// The pull request's number.
    pub pull_request_number: i64,
    /// The review's text.
    pub body: &'a str,
    /// Its inline comments; GitHub refusing them, the review is posted without them.
    pub comments: &'a [ReviewComment],
}

/// What GitHub answered one request: its status, `Retry-After` header (when present), and body.
#[derive(Debug)]
struct Answer {
    status: u16,
    retry_after: Option<String>,
    body: Value,
}

impl Answer {
    fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// What GitHub said of a refusal (`describeGitHubError`): its message, then the details
    /// of each error it lists, or its status when it said nothing.
    fn describe(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(message) = self
            .body
            .get("message")
            .and_then(Value::as_str)
            .filter(|message| !message.is_empty())
        {
            parts.push(message.to_string());
        }
        if let Some(errors) = self.body.get("errors").and_then(Value::as_array) {
            let details: Vec<String> = errors
                .iter()
                .map(|error| match error {
                    Value::String(text) => text.clone(),
                    other => match other.get("message").and_then(Value::as_str) {
                        Some(message) => message.to_string(),
                        None => ["field", "code"]
                            .iter()
                            .filter_map(|key| other.get(*key).and_then(Value::as_str))
                            .filter(|part| !part.is_empty())
                            .collect::<Vec<_>>()
                            .join(" "),
                    },
                })
                .filter(|detail| !detail.is_empty())
                .collect();
            if !details.is_empty() {
                parts.push(format!("({})", details.join("; ")));
            }
        }
        if parts.is_empty() {
            return format!("GitHub answered HTTP {}", self.status);
        }
        parts.join(" ")
    }
}

/// A token GitHub minted, or the description of why it could not for what was named
/// (HTTP 422: a repository the installation does not know by that name).
enum Minted {
    Token(InstallationToken),
    Unprocessable(String),
}

/// A token of an installation, as GitHub minted it: the token, and when GitHub ends it
/// (an hour on). The token is never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct InstallationToken {
    /// The token.
    pub token: String,
    /// When GitHub ends it, as GitHub said (`expires_at`), when it said.
    pub expires_at: Option<String>,
}

impl fmt::Debug for InstallationToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstallationToken")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// GitHub's own slug rule, applied to an App's display name (`slugifyAppName`): lower case,
/// every run of other characters than letters and digits one hyphen, none at the ends. None
/// for a name that says nothing.
pub fn slugify_app_name(name: &str) -> Option<String> {
    let mut slug = String::new();
    for character in name.trim().chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    (!slug.is_empty()).then(|| slug.to_string())
}

/// The login GitHub attributes the App's own comments to (`toBotLogin`).
pub fn bot_login(app_slug: &str) -> String {
    format!("{}[bot]", app_slug.to_lowercase())
}

/// The OneUptime GitHub App, as this server signs and asks as it.
#[derive(Clone)]
pub struct GitHubApp {
    app_id: String,
    private_key: String,
    api_base: String,
    http: Result<reqwest::Client, String>,
}

impl fmt::Debug for GitHubApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubApp")
            .field("app_id", &self.app_id)
            .field("private_key", &"<redacted>")
            .field("api_base", &self.api_base)
            .finish()
    }
}

impl GitHubApp {
    /// The App `app_id` (`GITHUB_APP_ID`) signs as with `private_key`
    /// (`GITHUB_APP_PRIVATE_KEY`: PEM, or PEM in base64), or `None` without both: a server
    /// with no GitHub App configured asks GitHub nothing as one.
    pub fn from_settings(app_id: Option<&str>, private_key: Option<&str>) -> Option<Self> {
        let app_id = app_id.map(str::trim).filter(|value| !value.is_empty())?;
        let private_key = private_key
            .map(str::trim)
            .filter(|value| !value.is_empty())?;
        Some(Self::new(app_id, private_key))
    }

    /// The App `app_id`, signing with `private_key`, asking GitHub's REST API.
    pub fn new(app_id: impl Into<String>, private_key: impl Into<String>) -> Self {
        let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .timeout(REQUEST_TIMEOUT)
            .user_agent("OneUptime-GitHub-App")
            .redirect(same_server_redirects())
            .build()
            .map_err(|error| format!("The HTTP client for GitHub could not be built: {error}"));
        Self {
            app_id: app_id.into(),
            private_key: private_key.into(),
            api_base: GITHUB_API_BASE.to_string(),
            http,
        }
    }

    /// The same App, asking the REST API at `api_base` (a GitHub Enterprise Server, or a
    /// test's server).
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_api_base(mut self, api_base: impl Into<String>) -> Self {
        self.api_base = api_base.into().trim_end_matches('/').to_string();
        self
    }

    /// The name GitHub knows the App by (`GET /app`'s `slug`): what people type after the
    /// "@", and what its bot login is named after. Asked of GitHub rather than read from
    /// `GITHUB_APP_NAME`, which holds the App's display name.
    pub async fn read_slug(&self) -> Result<Option<String>, GitHubAppError> {
        let jwt = self.app_jwt()?;
        let answer = self
            .send(
                self.http()?
                    .get(format!("{}/app", self.api_base))
                    .bearer_auth(jwt),
                "OneUptime asked GitHub for its GitHub App's name, and",
            )
            .await?;
        if !answer.is_success() {
            return Err(GitHubAppError::Failed(format!(
                "GitHub did not answer the GitHub App's name. {}",
                answer.describe()
            )));
        }
        Ok(answer
            .body
            .get("slug")
            .and_then(Value::as_str)
            .filter(|slug| !slug.is_empty())
            .map(str::to_string))
    }

    fn http(&self) -> Result<&reqwest::Client, GitHubAppError> {
        self.http
            .as_ref()
            .map_err(|reason| GitHubAppError::Failed(reason.clone()))
    }

    /// The App's JWT (`generateAppJWT`): RS256, issued a minute back for a clock that runs
    /// behind, good for nine minutes.
    pub fn app_jwt(&self) -> Result<String, GitHubAppError> {
        let key = read_private_key(&self.private_key)?;
        let now = chrono::Utc::now().timestamp();
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(
            json!({
                "iat": now - 60,
                "exp": now + APP_JWT_LIFETIME_SECONDS,
                "iss": self.app_id,
            })
            .to_string(),
        );
        let signing_input = format!("{header}.{payload}");
        let mut signature = vec![0_u8; key.public_modulus_len()];
        key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut signature,
        )
        .map_err(|_| GitHubAppError::Key("the private key could not sign.".to_string()))?;
        Ok(format!(
            "{signing_input}.{}",
            URL_SAFE_NO_PAD.encode(&signature)
        ))
    }

    /// Sends `request` with the headers every request to GitHub's REST API carries, and
    /// reads what GitHub answered.
    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        doing: &str,
    ) -> Result<Answer, GitHubAppError> {
        let response = request
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
            .send_measured()
            .await
            .map_err(|error| {
                GitHubAppError::Failed(format!("{doing} GitHub could not be reached: {error}"))
            })?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let text = read_bounded_response_text(response, GITHUB_MAX_RESPONSE_BYTES)
            .await
            .map_err(|error| match error {
                BoundedReadError::TooLarge => GitHubAppError::Failed(format!(
                    "{doing} GitHub answered with more than OneUptime reads at once."
                )),
                BoundedReadError::Transport(err) => GitHubAppError::Failed(format!(
                    "{doing} GitHub's answer could not be read: {err}"
                )),
            })?;
        let body = serde_json::from_str(&text).unwrap_or(Value::Null);
        Ok(Answer {
            status,
            retry_after,
            body,
        })
    }

    /// An installation token as `request` asks it (`getInstallationAccessToken`).
    async fn mint(&self, installation_id: &str, request: &Value) -> Result<Minted, GitHubAppError> {
        let jwt = self.app_jwt()?;
        let url = format!(
            "{}/app/installations/{}/access_tokens",
            self.api_base,
            encode(installation_id)
        );
        let doing =
            format!("OneUptime asked GitHub for a token of installation {installation_id}, and");
        let answer = self
            .send(
                self.http()?.post(url).bearer_auth(jwt).json(request),
                &doing,
            )
            .await?;
        if answer.status == 404 {
            return Err(GitHubAppError::InstallationNotFound);
        }
        if answer.status == 422 {
            return Ok(Minted::Unprocessable(answer.describe()));
        }
        if !answer.is_success() {
            return Err(GitHubAppError::Failed(format!(
                "GitHub refused a token for installation {installation_id}. {}",
                answer.describe()
            )));
        }
        let expires_at = answer
            .body
            .get("expires_at")
            .and_then(Value::as_str)
            .filter(|at| !at.is_empty())
            .map(str::to_string);
        answer
            .body
            .get("token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(|token| {
                Minted::Token(InstallationToken {
                    token: token.to_string(),
                    expires_at: expires_at.clone(),
                })
            })
            .ok_or_else(|| {
                GitHubAppError::Failed(format!(
                    "GitHub answered no token for installation {installation_id}."
                ))
            })
    }

    /// A token of the whole installation `installation_id`, optionally narrowed to `permissions`
    /// (`getInstallationAccessToken`).
    pub async fn installation_access_token(
        &self,
        installation_id: &str,
        permissions: Option<&[(&str, &str)]>,
    ) -> Result<InstallationToken, GitHubAppError> {
        let request = match permissions {
            Some(permissions) if !permissions.is_empty() => {
                let map: Map<String, Value> = permissions
                    .iter()
                    .map(|(name, access)| ((*name).to_string(), json!(access)))
                    .collect();
                json!({ "permissions": map })
            }
            _ => json!({}),
        };
        match self.mint(installation_id, &request).await? {
            Minted::Token(token) => Ok(token),
            Minted::Unprocessable(description) => Err(GitHubAppError::Failed(format!(
                "GitHub refused a token for installation {installation_id}. {description}"
            ))),
        }
    }

    /// A token of the installation for the one repository `organization_name/repository_name`
    /// with `permissions` (`getRepositoryAccessToken`): named first, and when GitHub knows no
    /// repository by that name (renamed since it was connected), by the id GitHub answers
    /// for the name, read with a token that can read metadata alone. Either way the token
    /// reaches that one repository, or none is minted.
    pub async fn repository_token(
        &self,
        installation_id: &str,
        organization_name: &str,
        repository_name: &str,
        permissions: &[(&str, &str)],
    ) -> Result<String, GitHubAppError> {
        self.repository_access_token(
            installation_id,
            organization_name,
            repository_name,
            permissions,
        )
        .await
        .map(|minted| minted.token)
    }

    /// [`Self::repository_token`], with when GitHub ends it (`getRepositoryAccessToken`'s
    /// `GitHubInstallationToken`): what a Runner is handed to push a fix's branch with.
    pub async fn repository_access_token(
        &self,
        installation_id: &str,
        organization_name: &str,
        repository_name: &str,
        permissions: &[(&str, &str)],
    ) -> Result<InstallationToken, GitHubAppError> {
        let permissions: Map<String, Value> = permissions
            .iter()
            .map(|(name, access)| ((*name).to_string(), json!(access)))
            .collect();
        let by_name = json!({
            "permissions": permissions,
            "repositories": [repository_name],
        });
        let refusal = match self.mint(installation_id, &by_name).await? {
            Minted::Token(token) => return Ok(token),
            Minted::Unprocessable(description) => description,
        };
        let Some(repository_id) = self
            .find_repository_id(installation_id, organization_name, repository_name)
            .await?
        else {
            return Err(GitHubAppError::Failed(format!(
                "GitHub refused a token for {organization_name}/{repository_name}. {refusal}"
            )));
        };
        let by_id = json!({
            "permissions": permissions,
            "repository_ids": [repository_id],
        });
        match self.mint(installation_id, &by_id).await? {
            Minted::Token(token) => Ok(token),
            Minted::Unprocessable(description) => Err(GitHubAppError::Failed(format!(
                "GitHub refused a token for {organization_name}/{repository_name}. {description}"
            ))),
        }
    }

    /// The id of the repository GitHub answers for this name, as the installation reads it
    /// (following a rename, as GitHub does), or `None` when it cannot read it
    /// (`findInstallationRepositoryId`).
    async fn find_repository_id(
        &self,
        installation_id: &str,
        organization_name: &str,
        repository_name: &str,
    ) -> Result<Option<i64>, GitHubAppError> {
        let request = json!({ "permissions": { "metadata": "read" } });
        let token = match self.mint(installation_id, &request).await? {
            Minted::Token(minted) => minted.token,
            Minted::Unprocessable(_) => return Ok(None),
        };
        let url = format!(
            "{}/repos/{}/{}",
            self.api_base,
            encode(organization_name),
            encode(repository_name)
        );
        let answer = self
            .send(
                self.http()?.get(url).bearer_auth(token),
                "OneUptime asked GitHub which repository it names so, and",
            )
            .await?;
        if !answer.is_success() {
            return Ok(None);
        }
        Ok(answer
            .body
            .get("id")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0))
    }

    /// Opens a code fix's pull request, ready for review (`openFixPullRequest`), with a token
    /// of the installation for that one repository that can open pull requests and nothing
    /// else, which never leaves this server. When GitHub says one is open for the branch
    /// already (HTTP 422: asked again after an answer the worker did not get), the open one
    /// is answered instead, so a fix opens one pull request however often it is asked.
    pub async fn open_fix_pull_request(
        &self,
        request: &FixPullRequest<'_>,
    ) -> Result<OpenedPullRequest, GitHubAppError> {
        let token = self
            .repository_token(
                request.installation_id,
                request.organization_name,
                request.repository_name,
                PULL_REQUEST_PERMISSIONS,
            )
            .await?;
        let repository_api = format!(
            "{}/repos/{}/{}",
            self.api_base,
            encode(request.organization_name),
            encode(request.repository_name)
        );
        let doing = "OneUptime asked GitHub to open the pull request, and";
        const MAX_OPEN_RETRIES: u32 = 3;
        let head = format!("{}:{}", request.organization_name, request.head_branch_name);

        let mut attempt = 0u32;
        loop {
            if attempt > 0 {
                // Before retrying a transient failure, check whether the earlier request actually
                // opened the pull request so we never create two pull requests for one branch.
                if let Ok(open) = self
                    .send(
                        self.http()?
                            .get(format!("{repository_api}/pulls"))
                            .bearer_auth(&token)
                            .query(&[
                                ("head", head.as_str()),
                                ("base", request.base_branch_name),
                                ("state", "open"),
                            ]),
                        doing,
                    )
                    .await
                {
                    if let Some(first) = open
                        .is_success()
                        .then_some(&open.body)
                        .and_then(Value::as_array)
                        .and_then(|pull_requests| pull_requests.first())
                    {
                        return read_opened_pull_request(first, request.title, false);
                    }
                }
            }

            let sent = self
                .send(
                    self.http()?
                        .post(format!("{repository_api}/pulls"))
                        .bearer_auth(&token)
                        .json(&json!({
                            "base": request.base_branch_name,
                            "head": request.head_branch_name,
                            "title": request.title,
                            "body": request.body,
                            "draft": false,
                        })),
                    doing,
                )
                .await;

            match sent {
                Ok(answer) if answer.is_success() => {
                    return read_opened_pull_request(&answer.body, request.title, true);
                }
                Ok(answer) => {
                    let is_transient = matches!(answer.status, 429 | 500 | 502 | 503 | 504);
                    if is_transient && attempt < MAX_OPEN_RETRIES {
                        let wait =
                            crate::hosts::api::parse_retry_after(answer.retry_after.as_ref())
                                .unwrap_or_else(|| crate::hosts::http::back_off_delay(attempt));
                        tokio::time::sleep(wait).await;
                        attempt += 1;
                        continue;
                    }
                    let description = answer.describe();
                    if answer.status == 422 && description.to_lowercase().contains("already exists")
                    {
                        let open = self
                            .send(
                                self.http()?
                                    .get(format!("{repository_api}/pulls"))
                                    .bearer_auth(&token)
                                    .query(&[
                                        ("head", head.as_str()),
                                        ("base", request.base_branch_name),
                                        ("state", "open"),
                                    ]),
                                doing,
                            )
                            .await?;
                        if let Some(first) = open
                            .is_success()
                            .then_some(&open.body)
                            .and_then(Value::as_array)
                            .and_then(|pull_requests| pull_requests.first())
                        {
                            return read_opened_pull_request(first, request.title, false);
                        }
                    }
                    return Err(GitHubAppError::Failed(format!(
                        "GitHub did not open the pull request. {description}"
                    )));
                }
                Err(err) if attempt < MAX_OPEN_RETRIES => {
                    tokio::time::sleep(crate::hosts::http::back_off_delay(attempt)).await;
                    attempt += 1;
                    let _ = err;
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Posts a review on a pull request, as a comment - it approves nothing and asks for no
    /// change (`createPullRequestReview`) - and answers where it is read. When GitHub refuses
    /// its inline comments (HTTP 422: a line the pull request does not change), the review
    /// is posted without them.
    pub async fn create_pull_request_review(
        &self,
        review: &PullRequestReview<'_>,
    ) -> Result<String, GitHubAppError> {
        let token = self
            .repository_token(
                review.installation_id,
                review.organization_name,
                review.repository_name,
                PULL_REQUEST_PERMISSIONS,
            )
            .await?;
        let url = format!(
            "{}/repos/{}/{}/pulls/{}/reviews",
            self.api_base,
            encode(review.organization_name),
            encode(review.repository_name),
            review.pull_request_number
        );
        let without_comments = json!({ "body": review.body, "event": "COMMENT" });
        let with_comments = if review.comments.is_empty() {
            without_comments.clone()
        } else {
            json!({
                "body": review.body,
                "event": "COMMENT",
                "comments": review
                    .comments
                    .iter()
                    .map(|comment| json!({
                        "path": comment.path,
                        "line": comment.line,
                        "side": "RIGHT",
                        "body": comment.body,
                    }))
                    .collect::<Vec<_>>(),
            })
        };
        let doing = "OneUptime asked GitHub to post the review, and";
        let mut answer = self
            .send(
                self.http()?
                    .post(&url)
                    .bearer_auth(&token)
                    .json(&with_comments),
                doing,
            )
            .await?;
        if !answer.is_success() && answer.status == 422 && !review.comments.is_empty() {
            answer = self
                .send(
                    self.http()?
                        .post(&url)
                        .bearer_auth(&token)
                        .json(&without_comments),
                    doing,
                )
                .await?;
        }
        if !answer.is_success() {
            return Err(GitHubAppError::Failed(format!(
                "GitHub did not post the review. {}",
                answer.describe()
            )));
        }
        Ok(answer
            .body
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }
}

/// A pull request as GitHub answered it (`readOpenedFixPullRequest`), or a refusal when it
/// names no number or no address.
fn read_opened_pull_request(
    pull_request: &Value,
    title: &str,
    is_new: bool,
) -> Result<OpenedPullRequest, GitHubAppError> {
    let number = pull_request
        .get("number")
        .and_then(Value::as_i64)
        .filter(|number| *number > 0);
    let html_url = pull_request
        .get("html_url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty());
    let (Some(number), Some(html_url)) = (number, html_url) else {
        return Err(GitHubAppError::Failed(
            NOT_A_PULL_REQUEST_MESSAGE.to_string(),
        ));
    };
    let id = pull_request
        .get("id")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .unwrap_or(number);
    let title = pull_request
        .get("title")
        .and_then(Value::as_str)
        .filter(|answered| !answered.is_empty())
        .unwrap_or(title)
        .to_string();
    Ok(OpenedPullRequest {
        id,
        number,
        html_url: html_url.to_string(),
        title,
        is_new,
    })
}

/// The App's private key: PEM (PKCS#1 or PKCS#8, its line breaks written as `\n` or not),
/// or PEM in base64.
fn read_private_key(raw: &str) -> Result<RsaKeyPair, GitHubAppError> {
    let trimmed = raw.trim();
    let pem = if trimmed.contains("-----BEGIN") {
        trimmed.replace("\\n", "\n")
    } else {
        let decoded = STANDARD.decode(trimmed).map_err(|_| {
            GitHubAppError::Key("GITHUB_APP_PRIVATE_KEY is neither PEM nor base64.".to_string())
        })?;
        String::from_utf8(decoded).map_err(|_| {
            GitHubAppError::Key("GITHUB_APP_PRIVATE_KEY in base64 is not PEM.".to_string())
        })?
    };
    let body: String = pem
        .lines()
        .filter(|line| !line.trim_start().starts_with("-----"))
        .map(str::trim)
        .collect();
    let der = STANDARD.decode(body).map_err(|_| {
        GitHubAppError::Key("GITHUB_APP_PRIVATE_KEY holds no readable PEM.".to_string())
    })?;
    let key = if pem.contains("BEGIN RSA PRIVATE KEY") {
        RsaKeyPair::from_der(&der)
    } else {
        RsaKeyPair::from_pkcs8(&der).or_else(|_| RsaKeyPair::from_der(&der))
    };
    key.map_err(|_| {
        GitHubAppError::Key("GITHUB_APP_PRIVATE_KEY is not an RSA private key.".to_string())
    })
}

/// `encodeURIComponent(value)`: a name as one segment of a path.
fn encode(value: &str) -> String {
    crate::js::encode_uri_component(value)
}

/// Redirects followed only to the server asked, and only so many.
pub(crate) fn same_server_redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let same_server = attempt.previous().first().is_some_and(|first| {
            first.scheme() == attempt.url().scheme()
                && first.host_str() == attempt.url().host_str()
                && first.port_or_known_default() == attempt.url().port_or_known_default()
        });
        if !same_server {
            attempt.stop()
        } else if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("GitHub redirected too many times.")
        } else {
            attempt.follow()
        }
    })
}

#[cfg(test)]
mod tests;
