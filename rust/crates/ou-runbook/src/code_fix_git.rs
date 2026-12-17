//! Git clone, branch, commit, and push pipeline for AI code-fix tasks (#14097).
//!
//! Mirrors legacy Node `packages/Runner/Utils/GitCredentials.ts` and
//! `packages/Runner/Utils/RepositoryManager.ts`:
//!
//! - Ephemeral repository tokens NEVER enter git argv, `.git/config`, or the
//!   Runner's own process environment.
//! - Credentials are delivered exclusively through the git child process's
//!   environment via a temporary `0700` `GIT_ASKPASS` script (which contains no
//!   secret itself) AND `GIT_CONFIG_COUNT` / `http.<origin>/.extraHeader` Basic
//!   authentication scoped strictly to the remote's origin.
//! - Push commands run with `-c core.hooksPath=/dev/null` so repository hooks
//!   cannot execute with git credentials.
//! - Every command runs with a bounded wall-clock timeout, without
//!   `ONEUPTIME_RUNNER_*` environment variables, and with all output/errors
//!   scrubbed through [`SecretRedactor`].

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use ou_code_host::kind::CodeRepositoryType;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use url::Url;
use uuid::Uuid;

use crate::code_agent::{without_runner_own_environment, CodeAgentError};
use crate::governance::SecretRedactor;

/// Default username for GitHub App installation tokens (`GITHUB_TOKEN_USERNAME`).
pub const GITHUB_TOKEN_USERNAME: &str = "x-access-token";

/// Code hosts supported by the Rust Runner (`SUPPORTED_CODE_HOSTS`).
pub const SUPPORTED_CODE_HOSTS: &[&str] = &["GitHub", "GitLab", "Forgejo", "Git"];

/// Git config option disabling repository hooks during credentialed push.
pub const NO_HOOKS_OPTION: &str = "core.hooksPath=/dev/null";

/// Default author name for AI code-fix commits.
pub const AI_COMMIT_AUTHOR_NAME: &str = "OneUptime AI";

/// Default author email for AI code-fix commits.
pub const AI_COMMIT_AUTHOR_EMAIL: &str = "ai@oneuptime.com";

/// Per-operation wall-clock timeouts matching legacy `RepositoryManager.ts`.
pub const GIT_CLONE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Wall-clock timeout for `git push`.
pub const GIT_PUSH_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Default wall-clock timeout for local git commands (`checkout`, `status`, `commit`, `rev-parse`).
pub const GIT_DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

const TOKEN_ENV_NAME: &str = "ONEUPTIME_GIT_ACCESS_TOKEN";
const ASKPASS_SCRIPT: &str = "#!/bin/sh\n# Written by the OneUptime Runner. Contains no secret: the value is\n# supplied through the environment of the git process that runs this.\nprintf '%s' \"$ONEUPTIME_GIT_ACCESS_TOKEN\"\n";

/// Repository metadata returned by `/api/ai-agent-data/get-code-repositories`
/// or task detail endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeFixRepositorySpec {
    /// Repository row ID.
    pub id: String,
    /// Organization / owner name.
    pub organization_name: String,
    /// Repository name.
    pub repository_name: String,
    /// Optional explicit clone URL (when non-GitHub or overridden in tests).
    pub repository_url: Option<String>,
    /// Stored default branch name (e.g. `"main"`).
    pub main_branch_name: Option<String>,
    /// Optional setup command.
    pub setup_command: Option<String>,
    /// Optional build command.
    pub build_command: Option<String>,
    /// Optional test command.
    pub test_command: Option<String>,
    /// Optional service subdirectory inside the repository.
    pub service_path_in_repository: Option<String>,
    /// Optional episodic memory brief.
    pub memory_brief: Option<String>,
}

/// Ephemeral repository access token response from `/api/ai-agent-data/get-repository-token`.
///
/// The raw `token` is a secret and is NEVER printed in `{:?}` output (#13915).
#[derive(Clone, PartialEq, Eq)]
pub struct CodeFixRepositoryToken {
    /// Ephemeral access token (never printed in `Debug`).
    pub token: String,
    /// Explicit clone URL returned by the server, if any.
    pub repository_url: Option<String>,
    /// Organization / owner name.
    pub organization_name: Option<String>,
    /// Repository name.
    pub repository_name: Option<String>,
    /// Username Git signs in with (defaults to `x-access-token`).
    pub username: String,
    /// Whether the server opens the pull request via `open-pull-request`: only when it
    /// says so (`serverOpensPullRequest: true`); an older server says nothing, and the
    /// Runner opens it itself, as Node's did.
    pub server_opens_pull_request: bool,
    /// Where the repository's Git server is, when it is not on GitHub
    /// (`CodeHostRunnerInfo`): none for a GitHub repository.
    pub code_host: Option<RunnerCodeHost>,
}

/// What a Runner is told about a repository that is not on GitHub, with its token (Node's
/// `CodeHostRunnerInfo`): where the Git server is, how Git signs in to it, and where its
/// API opens pull and merge requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerCodeHost {
    /// The host (`GitLab`, `Forgejo`, `Git`).
    pub kind: CodeRepositoryType,
    /// The server: `https://gitlab.example.com`.
    pub host_url: String,
    /// Its API: `https://gitlab.example.com/api/v4`; none for a Git server.
    pub api_url: Option<String>,
    /// The repository's page, when it has one.
    pub web_url: Option<String>,
    /// What Git is given with the token over HTTPS.
    pub username: Option<String>,
    /// A GitLab repository's project id, which its API reads it by.
    pub project_id: Option<String>,
    /// Whether the Runner opens a pull (or merge) request with its change.
    pub has_pull_requests: bool,
    /// Whether the Runner may reach the Git server on a private network (and over plain
    /// http there): a project's own Runner always may; a global Runner only where the
    /// server says so. Left out by an older server: not allowed.
    pub is_private_network_allowed: bool,
}

impl RunnerCodeHost {
    /// The `codeHost` of the token's answer, if there is one.
    pub fn read(raw: Option<&Value>) -> Option<Self> {
        let raw = raw.filter(|raw| raw.is_object())?;
        let kind = CodeRepositoryType::read(raw.get("type").and_then(Value::as_str));
        Some(Self {
            kind,
            host_url: non_empty_str(raw.get("hostUrl"))
                .map(|url| url.trim_end_matches('/').to_string())
                .unwrap_or_default(),
            api_url: non_empty_str(raw.get("apiUrl")),
            web_url: non_empty_str(raw.get("webUrl")),
            username: non_empty_str(raw.get("username")),
            project_id: match raw.get("projectId") {
                Some(Value::Number(id)) => Some(id.to_string()),
                other => non_empty_str(other),
            },
            has_pull_requests: raw
                .get("hasPullRequests")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| kind.has_pull_requests()),
            is_private_network_allowed: raw
                .get("isPrivateNetworkAllowed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }
}

impl CodeFixRepositoryToken {
    /// Whether the repository's host takes pull requests from OneUptime: every one but a
    /// plain Git repository (`PullRequestOpener.hasPullRequests`).
    pub fn has_pull_requests(&self) -> bool {
        self.code_host
            .as_ref()
            .is_none_or(|code_host| code_host.has_pull_requests)
    }

    /// The host the repository is on: GitHub when the server named none.
    pub fn kind(&self) -> CodeRepositoryType {
        self.code_host
            .as_ref()
            .map_or(CodeRepositoryType::GitHub, |code_host| code_host.kind)
    }

    /// The host's name for a pull request: GitLab's is a merge request
    /// (`PullRequestOpener.getPullRequestTerm`).
    pub fn pull_request_term(&self) -> &'static str {
        self.kind().pull_request_term()
    }
}

impl fmt::Debug for CodeFixRepositoryToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeFixRepositoryToken")
            .field("token_set", &!self.token.is_empty())
            .field("repository_url", &self.repository_url)
            .field("organization_name", &self.organization_name)
            .field("repository_name", &self.repository_name)
            .field("username", &self.username)
            .field("server_opens_pull_request", &self.server_opens_pull_request)
            .field("code_host", &self.code_host)
            .finish_non_exhaustive()
    }
}

/// Result of cloning a repository into the task workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClonedRepository {
    /// Full path to the cloned repository root.
    pub repo_path: PathBuf,
    /// Actual checked-out base branch resolved via `git rev-parse --abbrev-ref HEAD`.
    pub base_branch: String,
    /// Clean (unauthenticated) remote URL used for cloning.
    pub remote_url: String,
}

/// Ephemeral `GIT_ASKPASS` + environment-scoped HTTP Basic auth handle.
///
/// Deletes its private `0700` directory automatically on drop, and never prints
/// credentials in `{:?}` output (#13915).
pub struct GitCredentialHandle {
    temp_dir: PathBuf,
    env: BTreeMap<String, String>,
}

impl fmt::Debug for GitCredentialHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keys: Vec<&str> = self.env.keys().map(String::as_str).collect();
        f.debug_struct("GitCredentialHandle")
            .field("temp_dir", &self.temp_dir)
            .field("env_keys", &keys)
            .finish_non_exhaustive()
    }
}

impl Drop for GitCredentialHandle {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}

impl GitCredentialHandle {
    /// Creates an ephemeral credential handle under `parent_temp_dir` for one
    /// git command (`clone` or `push`).
    pub fn create(
        parent_temp_dir: &Path,
        token: &str,
        username: &str,
        remote_url: &str,
    ) -> Result<Self, CodeAgentError> {
        let temp_dir = parent_temp_dir.join(format!("oneuptime-git-cred-{}", Uuid::new_v4()));
        fs::create_dir_all(&temp_dir)
            .map_err(|e| CodeAgentError::Io(format!("create git credential dir: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&temp_dir, fs::Permissions::from_mode(0o700))
                .map_err(|e| CodeAgentError::Io(format!("chmod git credential dir: {e}")))?;
        }

        let askpass_path = temp_dir.join("askpass.sh");
        fs::write(&askpass_path, ASKPASS_SCRIPT)
            .map_err(|e| CodeAgentError::Io(format!("write git askpass script: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&askpass_path, fs::Permissions::from_mode(0o700))
                .map_err(|e| CodeAgentError::Io(format!("chmod git askpass script: {e}")))?;
        }

        let mut env = BTreeMap::new();
        env.insert("GIT_TERMINAL_PROMPT".to_string(), "0".to_string());
        env.insert(
            "GIT_ASKPASS".to_string(),
            askpass_path.to_string_lossy().into_owned(),
        );
        env.insert(TOKEN_ENV_NAME.to_string(), token.to_string());

        // For http(s) remotes, supply an origin-scoped HTTP Basic header via
        // GIT_CONFIG_* environment variables (git 2.31+) so credentials go up
        // front without entering argv or `.git/config`.
        if let Ok(parsed) = Url::parse(remote_url) {
            if matches!(parsed.scheme(), "http" | "https") && parsed.origin().is_tuple() {
                let origin = parsed.origin().ascii_serialization();
                let effective_user = if username.trim().is_empty() {
                    GITHUB_TOKEN_USERNAME
                } else {
                    username.trim()
                };
                let basic = BASE64_STANDARD.encode(format!("{effective_user}:{token}"));
                env.insert("GIT_CONFIG_COUNT".to_string(), "1".to_string());
                env.insert(
                    "GIT_CONFIG_KEY_0".to_string(),
                    format!("http.{origin}/.extraHeader"),
                );
                env.insert(
                    "GIT_CONFIG_VALUE_0".to_string(),
                    format!("Authorization: Basic {basic}"),
                );
            }
        }

        Ok(Self { temp_dir, env })
    }

    /// Returns the child-process environment overrides carrying the ephemeral credentials.
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.env
    }
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Extracts repository specs from `/api/ai-agent-data/get-code-repositories`
/// or a task-details payload carrying a `repositories` array.
pub fn parse_code_repositories(payload: &Value) -> Vec<CodeFixRepositorySpec> {
    let Some(arr) = payload.get("repositories").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(id) = non_empty_str(item.get("id").or_else(|| item.get("_id"))) else {
            continue;
        };
        let organization_name = non_empty_str(item.get("organizationName")).unwrap_or_default();
        let repository_name = non_empty_str(item.get("repositoryName"))
            .or_else(|| non_empty_str(item.get("name")))
            .unwrap_or_default();
        out.push(CodeFixRepositorySpec {
            id,
            organization_name,
            repository_name,
            repository_url: non_empty_str(item.get("repositoryUrl")),
            main_branch_name: non_empty_str(item.get("mainBranchName")),
            setup_command: non_empty_str(item.get("setupCommand")),
            build_command: non_empty_str(item.get("buildCommand")),
            test_command: non_empty_str(item.get("testCommand")),
            service_path_in_repository: non_empty_str(item.get("servicePathInRepository")),
            memory_brief: non_empty_str(item.get("memoryBrief")),
        });
    }
    out
}

/// Parses the response from `/api/ai-agent-data/get-repository-token`.
pub fn parse_repository_token(payload: &Value) -> Option<CodeFixRepositoryToken> {
    let token = non_empty_str(payload.get("token"))?;
    let username = payload
        .get("codeHost")
        .and_then(|host| non_empty_str(host.get("username")))
        .or_else(|| non_empty_str(payload.get("username")))
        .unwrap_or_else(|| GITHUB_TOKEN_USERNAME.to_string());
    // Only a server that says it opens the pull request does (Node's Runner reads
    // `serverOpensPullRequest === true`).
    let server_opens_pull_request = payload
        .get("serverOpensPullRequest")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(CodeFixRepositoryToken {
        token,
        repository_url: non_empty_str(payload.get("repositoryUrl")),
        organization_name: non_empty_str(payload.get("organizationName")),
        repository_name: non_empty_str(payload.get("repositoryName")),
        username,
        server_opens_pull_request,
        code_host: RunnerCodeHost::read(payload.get("codeHost")),
    })
}

/// Computes the clean (unauthenticated) git remote URL for a repository.
///
/// Strips any embedded userinfo from an explicit URL so tokens are never stored
/// in `.git/config` or exposed via git argv/errors.
pub fn resolve_clean_remote_url(
    spec: &CodeFixRepositorySpec,
    token_info: &CodeFixRepositoryToken,
) -> Result<String, CodeAgentError> {
    let raw = token_info
        .repository_url
        .as_deref()
        .or(spec.repository_url.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(url_str) = raw {
        if url_str.starts_with('-') {
            return Err(CodeAgentError::WorkspaceRefused(
                "repository URL must not start with `-`".to_string(),
            ));
        }
        // Allow `file://` URLs (local bare repos in tests) as well as `http://` / `https://`.
        if let Ok(mut parsed) = Url::parse(url_str) {
            if !matches!(parsed.scheme(), "https" | "http" | "file") {
                return Err(CodeAgentError::WorkspaceRefused(format!(
                    "unsupported git remote URL scheme `{}`",
                    parsed.scheme()
                )));
            }
            if matches!(parsed.scheme(), "https" | "http") {
                let _ = parsed.set_password(None);
                // Keep username only if none was provided; prefer clean URL without embedded creds.
                if !parsed.username().is_empty() {
                    let _ = parsed.set_username("");
                }
            }
            return Ok(parsed.to_string());
        }
        return Err(CodeAgentError::WorkspaceRefused(format!(
            "invalid git remote URL `{url_str}`"
        )));
    }

    let org = token_info
        .organization_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&spec.organization_name);
    let repo = token_info
        .repository_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&spec.repository_name);
    if org.is_empty() || repo.is_empty() {
        return Err(CodeAgentError::WorkspaceRefused(
            "repository is missing both repositoryUrl and organizationName/repositoryName"
                .to_string(),
        ));
    }
    Ok(format!("https://github.com/{org}/{repo}.git"))
}

fn sanitize_dir_component(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "repo".to_string()
    } else {
        trimmed.to_string()
    }
}

fn host_env_without_runner() -> BTreeMap<String, String> {
    let base: BTreeMap<String, String> = std::env::vars_os()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    without_runner_own_environment(&base)
}

async fn run_git(
    cwd: &Path,
    args: &[&str],
    extra_env: Option<&BTreeMap<String, String>>,
    timeout: Duration,
    redactor: &SecretRedactor,
) -> Result<String, CodeAgentError> {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env_clear();

    let mut env = host_env_without_runner();
    env.insert("GIT_TERMINAL_PROMPT".to_string(), "0".to_string());
    if let Some(extra) = extra_env {
        for (k, v) in extra {
            env.insert(k.clone(), v.clone());
        }
    }
    cmd.envs(env);

    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| {
            CodeAgentError::Io(format!(
                "git command timed out after {}s",
                timeout.as_secs()
            ))
        })?
        .map_err(|e| CodeAgentError::Io(format!("failed to spawn git: {e}")))?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        let combined = format!("{stderr}\n{stdout}").trim().to_string();
        let redacted = redactor.redact(&combined, &[]);
        return Err(CodeAgentError::Io(format!(
            "git {} failed (status {}): {redacted}",
            args.first().copied().unwrap_or("command"),
            output
                .status
                .code()
                .map_or_else(|| "signal".to_string(), |c| c.to_string())
        )));
    }
    Ok(stdout)
}

fn may_be_missing_remote_branch(err_msg: &str) -> bool {
    let lower = err_msg.to_ascii_lowercase();
    lower.contains("remote branch")
        && (lower.contains("not found") || lower.contains("does not exist"))
        || lower.contains("could not find remote branch")
}

/// Clones `spec` into `work_dir` using ephemeral `GIT_ASKPASS` + origin-scoped
/// Basic auth, falling back to the remote's default branch if `base_branch`
/// does not exist on the remote.
pub async fn clone_repository(
    spec: &CodeFixRepositorySpec,
    token_info: &CodeFixRepositoryToken,
    work_dir: &Path,
    cred_parent_dir: &Path,
    base_branch: Option<&str>,
    redactor: &SecretRedactor,
) -> Result<ClonedRepository, CodeAgentError> {
    if !token_info.token.is_empty() {
        redactor.register(&token_info.token, "repository-token");
    }

    let remote_url = resolve_clean_remote_url(spec, token_info)?;
    let dir_name = format!(
        "{}-{}",
        sanitize_dir_component(&spec.organization_name),
        sanitize_dir_component(&spec.repository_name)
    );
    let repo_path = work_dir.join(dir_name);
    let repo_path_str = repo_path.to_string_lossy().into_owned();

    let creds = GitCredentialHandle::create(
        cred_parent_dir,
        &token_info.token,
        &token_info.username,
        &remote_url,
    )?;

    let requested_branch = base_branch
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('-'));

    let clone_result = if let Some(branch) = requested_branch {
        let args = [
            "clone",
            "--single-branch",
            "--branch",
            branch,
            "--",
            remote_url.as_str(),
            repo_path_str.as_str(),
        ];
        match run_git(
            work_dir,
            &args,
            Some(creds.env()),
            GIT_CLONE_TIMEOUT,
            redactor,
        )
        .await
        {
            Ok(_) => Ok(()),
            Err(err) if may_be_missing_remote_branch(&err.to_string()) => {
                let _ = fs::remove_dir_all(&repo_path);
                let fallback_args = ["clone", "--", remote_url.as_str(), repo_path_str.as_str()];
                run_git(
                    work_dir,
                    &fallback_args,
                    Some(creds.env()),
                    GIT_CLONE_TIMEOUT,
                    redactor,
                )
                .await
                .map(|_| ())
            }
            Err(err) => Err(err),
        }
    } else {
        let args = ["clone", "--", remote_url.as_str(), repo_path_str.as_str()];
        run_git(
            work_dir,
            &args,
            Some(creds.env()),
            GIT_CLONE_TIMEOUT,
            redactor,
        )
        .await
        .map(|_| ())
    };

    // Drop ephemeral credentials immediately after clone so the code agent never
    // shares the disk lifetime of the askpass helper.
    drop(creds);
    clone_result?;

    let checked_out_branch = run_git(
        &repo_path,
        &["rev-parse", "--abbrev-ref", "HEAD"],
        None,
        GIT_DEFAULT_TIMEOUT,
        redactor,
    )
    .await?
    .trim()
    .to_string();

    let resolved_base = if checked_out_branch.is_empty() || checked_out_branch == "HEAD" {
        requested_branch.unwrap_or("main").to_string()
    } else {
        checked_out_branch
    };

    Ok(ClonedRepository {
        repo_path,
        base_branch: resolved_base,
        remote_url,
    })
}

/// Checks out a new fix branch `head_branch` inside `repo_path`.
pub async fn checkout_new_branch(
    repo_path: &Path,
    head_branch: &str,
    redactor: &SecretRedactor,
) -> Result<(), CodeAgentError> {
    if head_branch.trim().is_empty() || head_branch.starts_with('-') {
        return Err(CodeAgentError::WorkspaceRefused(format!(
            "invalid head branch name `{head_branch}`"
        )));
    }
    run_git(
        repo_path,
        &["checkout", "-b", head_branch],
        None,
        GIT_DEFAULT_TIMEOUT,
        redactor,
    )
    .await?;
    Ok(())
}

/// Returns the list of modified / untracked file paths reported by `git status --porcelain`.
pub async fn git_changed_files(
    repo_path: &Path,
    redactor: &SecretRedactor,
) -> Result<Vec<String>, CodeAgentError> {
    let stdout = run_git(
        repo_path,
        &["status", "--porcelain"],
        None,
        GIT_DEFAULT_TIMEOUT,
        redactor,
    )
    .await?;
    let mut files = Vec::new();
    for line in stdout.lines() {
        if line.len() < 4 {
            continue;
        }
        let path_part = line[3..].trim();
        // Handle renames formatted as `old -> new`.
        let final_path = path_part
            .rsplit_once(" -> ")
            .map_or(path_part, |(_, new_path)| new_path)
            .trim_matches('"');
        if !final_path.is_empty() {
            files.push(final_path.to_string());
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// Stages all workspace changes, commits them as `OneUptime AI`, and pushes
/// `HEAD` to `refs/heads/<head_branch>` on `origin` with hooks disabled and
/// ephemeral credentials dropped immediately after push.
#[allow(clippy::too_many_arguments)]
pub async fn commit_and_push_changes(
    repo_path: &Path,
    head_branch: &str,
    commit_message: &str,
    token_info: &CodeFixRepositoryToken,
    remote_url: &str,
    cred_parent_dir: &Path,
    redactor: &SecretRedactor,
) -> Result<String, CodeAgentError> {
    if head_branch.trim().is_empty() || head_branch.starts_with('-') {
        return Err(CodeAgentError::WorkspaceRefused(format!(
            "invalid push branch name `{head_branch}`"
        )));
    }
    if !token_info.token.is_empty() {
        redactor.register(&token_info.token, "repository-token");
    }

    run_git(
        repo_path,
        &["add", "-A"],
        None,
        GIT_DEFAULT_TIMEOUT,
        redactor,
    )
    .await?;

    let clean_msg = redactor.redact(commit_message.trim(), &[]);
    let final_msg = if clean_msg.is_empty() {
        "fix: automated AI code fix by OneUptime".to_string()
    } else {
        clean_msg
    };

    run_git(
        repo_path,
        &[
            "-c",
            &format!("user.name={AI_COMMIT_AUTHOR_NAME}"),
            "-c",
            &format!("user.email={AI_COMMIT_AUTHOR_EMAIL}"),
            "-c",
            NO_HOOKS_OPTION,
            "commit",
            "-m",
            &final_msg,
        ],
        None,
        GIT_DEFAULT_TIMEOUT,
        redactor,
    )
    .await?;

    let commit_sha = run_git(
        repo_path,
        &["rev-parse", "HEAD"],
        None,
        GIT_DEFAULT_TIMEOUT,
        redactor,
    )
    .await?
    .trim()
    .to_string();

    let creds = GitCredentialHandle::create(
        cred_parent_dir,
        &token_info.token,
        &token_info.username,
        remote_url,
    )?;
    let refspec = format!("HEAD:refs/heads/{head_branch}");
    let push_res = run_git(
        repo_path,
        &[
            "-c",
            NO_HOOKS_OPTION,
            "push",
            "--set-upstream",
            "origin",
            &refspec,
        ],
        Some(creds.env()),
        GIT_PUSH_TIMEOUT,
        redactor,
    )
    .await;
    drop(creds);
    push_res?;

    Ok(commit_sha)
}
