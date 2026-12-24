//! Startup adapters that install `ou-ai`'s process-wide toolbox backends during `ou-app`
//! initialization (`#16084`, `A4-T8-02`):
//! - [`ou_ai::docs_tool_reads::install_docs_tool_reader`] backed by [`crate::mcp_docs::McpDocs`]
//!   (`ou-frontend-host`'s `DocsAiReader`);
//! - [`ou_ai::toolbox::install_code_write_backend`] backed by [`AppCodeWriteBackend`]
//!   (`ou-code-host`'s `GitHubApp::code_writer` + `CodeHostConnectionApi`);
//! - [`ou_ai::toolbox::install_data_store_response_backend`] backed by
//!   [`AppDataStoreResponseBackend`] (`ou-domain-platform::data_security::response::service::run`);
//! - [`ou_ai::toolbox::install_data_security_proposal_backend`] backed by
//!   [`AppDataSecurityProposalBackend`] (`ou-domain-platform::data_security::ai::proposal_actions`).

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_ai::code_fix::pull_request_opener::{
    GITHUB_APP_NOT_CONFIGURED_MESSAGE, GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE,
};
use ou_ai::docs_tool_reads::install_docs_tool_reader;
use ou_ai::toolbox::{
    install_code_write_backend, install_data_security_proposal_backend,
    install_data_store_response_backend, ApproveDataSecurityProposalRequest, BranchCommitResult,
    CodeFileWrite, CodeWriteBackend, CommitToBranchRequest, DataSecurityProposalBackend,
    DataSecurityProposalDecisionResult, DataStoreResponseBackend, DataStoreResponseRequest,
    DataStoreResponseResult, DismissDataSecurityProposalRequest, OpenPullRequestRequest,
    OpenedPullRequestResult,
};
use ou_code_host::github::app::conversation::ConversationRepository;
use ou_code_host::github::app::{FixPullRequest, GitHubApp};
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::{CodeHostTransport, GuardedTransport};
use ou_code_host::hosts::writes::CodeHostFileWrite;
use ou_code_host::kind::CodeRepositoryType;
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_security::ai::proposal_actions::{
    approve as approve_data_security_proposal, dismiss as dismiss_data_security_proposal,
    ApproveAsk, Press,
};
use ou_domain_platform::data_security::response::actions::ResponseAction;
use ou_domain_platform::data_security::response::service::{
    run as run_data_security_response, RunResponseInput,
};
use ou_model_hooks::DashboardUrl;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::keys;
use crate::mcp_docs::McpDocs;

const AI_BRANCH_PREFIX: &str = "oneuptime-ai";
const MAX_BRANCH_CREATE_ATTEMPTS: usize = 3;

/// Builds a Git-safe, machine-authored branch name (`oneuptime-ai/<slug>-<8hex>`), matching
/// Node's `CodeWriteTools.ts::buildAiBranchName`.
pub fn build_ai_branch_name(title: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = true;
    for ch in title.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            slug.push(lower);
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let slug = if slug.is_empty() { "change" } else { slug };
    let id = Uuid::new_v4().simple().to_string();
    let suffix = &id[id.len().saturating_sub(8)..];
    format!("{AI_BRANCH_PREFIX}/{slug}-{suffix}")
}

fn to_host_file_writes(changes: &[CodeFileWrite]) -> Vec<CodeHostFileWrite> {
    changes
        .iter()
        .map(|change| CodeHostFileWrite {
            file_path: change.file_path.clone(),
            content: change.content.clone(),
        })
        .collect()
}

fn git_unsupported_message(org: &str, repo: &str) -> String {
    format!(
        "{org}/{repo} is on a Git server, which has no pull requests for chat to open. Ask for the change in Code instead."
    )
}

/// Live `ou-code-host`-backed implementation of [`CodeWriteBackend`].
///
/// Writes to GitHub through the OneUptime GitHub App (verifying that the repository's installation
/// ID matches the project's bound installation) and to GitLab/Forgejo/Gitea through the
/// repository's stored [`CodeHostConnectionApi`]. Default and protected branches are always checked
/// live on the host and refused on [`CodeWriteBackend::commit_to_branch`].
#[derive(Clone)]
pub struct AppCodeWriteBackend {
    pool: PgPool,
    service: Arc<PgService>,
    transport: Arc<dyn CodeHostTransport>,
    github_app: Option<Arc<GitHubApp>>,
}

impl fmt::Debug for AppCodeWriteBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppCodeWriteBackend")
            .field("has_github_app", &self.github_app.is_some())
            .finish_non_exhaustive()
    }
}

impl AppCodeWriteBackend {
    /// Constructs a backend using `transport` for GitLab/Forgejo/Gitea HTTP requests.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        transport: Arc<dyn CodeHostTransport>,
        github_app: Option<Arc<GitHubApp>>,
    ) -> Self {
        Self {
            pool,
            service,
            transport,
            github_app,
        }
    }

    /// Constructs the production backend using `GuardedTransport`.
    pub fn guarded(
        pool: PgPool,
        service: Arc<PgService>,
        block_private_addresses: bool,
        github_app: Option<Arc<GitHubApp>>,
    ) -> Self {
        Self::new(
            pool,
            service,
            Arc::new(GuardedTransport::new(block_private_addresses)),
            github_app,
        )
    }

    async fn resolve_github_installation(
        &self,
        project_id: Uuid,
        repository_id: Uuid,
    ) -> Result<String, String> {
        let row = sqlx::query(
            r#"SELECT r."gitHubAppInstallationId" AS repo_install,
                      p."gitHubAppInstallationId" AS project_install
               FROM "CodeRepository" r
               INNER JOIN "Project" p ON p."_id" = r."projectId" AND p."deletedAt" IS NULL
               WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
        )
        .bind(repository_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| format!("Could not read repository GitHub installation: {error}"))?;

        let Some(row) = row else {
            return Err("Code repository not found in this project.".to_string());
        };
        let repo_install = row
            .try_get::<Option<String>, _>("repo_install")
            .map_err(|error| format!("Could not read repository installation column: {error}"))?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let project_install = row
            .try_get::<Option<String>, _>("project_install")
            .map_err(|error| format!("Could not read project installation column: {error}"))?
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        match (repo_install, project_install) {
            (Some(repo_id), Some(proj_id)) if repo_id == proj_id => Ok(repo_id),
            _ => Err(GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE.to_string()),
        }
    }

    async fn open_github_pull_request(
        &self,
        request: &OpenPullRequestRequest,
    ) -> Result<OpenedPullRequestResult, String> {
        let app = self
            .github_app
            .as_ref()
            .ok_or_else(|| GITHUB_APP_NOT_CONFIGURED_MESSAGE.to_string())?;
        let installation_id = self
            .resolve_github_installation(request.project_id, request.repository_id)
            .await?;
        let repo = ConversationRepository {
            installation_id: &installation_id,
            organization_name: &request.organization_name,
            repository_name: &request.repository_name,
        };
        let writer = app
            .code_writer(repo)
            .await
            .map_err(|error| error.to_string())?;
        let host_default = writer
            .default_branch_name()
            .await
            .map_err(|error| error.to_string())?;
        let base_branch = if host_default.trim().is_empty() {
            request.main_branch_name.as_str()
        } else {
            host_default.as_str()
        };

        let mut created_branch = None;
        for _ in 0..MAX_BRANCH_CREATE_ATTEMPTS {
            let candidate = build_ai_branch_name(&request.title);
            if writer
                .create_branch(&candidate, base_branch)
                .await
                .map_err(|error| error.to_string())?
            {
                created_branch = Some(candidate);
                break;
            }
        }
        let branch_name = created_branch.ok_or_else(|| {
            format!(
                "Could not create a fresh branch from \"{base_branch}\" in {}/{}.",
                request.organization_name, request.repository_name
            )
        })?;

        let files = to_host_file_writes(&request.changes);
        let commit = writer
            .commit_files(&branch_name, &request.commit_message, &files, &[])
            .await
            .map_err(|error| error.to_string())?;
        let opened = app
            .open_fix_pull_request(&FixPullRequest {
                installation_id: &installation_id,
                organization_name: &request.organization_name,
                repository_name: &request.repository_name,
                base_branch_name: base_branch,
                head_branch_name: &branch_name,
                title: &request.title,
                body: &request.description,
            })
            .await
            .map_err(|error| error.to_string())?;

        Ok(OpenedPullRequestResult {
            pull_request_number: opened.number,
            pull_request_url: opened.html_url,
            branch_name,
            commit_sha: commit.commit_sha,
        })
    }

    async fn commit_github_branch(
        &self,
        request: &CommitToBranchRequest,
    ) -> Result<BranchCommitResult, String> {
        let app = self
            .github_app
            .as_ref()
            .ok_or_else(|| GITHUB_APP_NOT_CONFIGURED_MESSAGE.to_string())?;
        let installation_id = self
            .resolve_github_installation(request.project_id, request.repository_id)
            .await?;
        let full_name = format!("{}/{}", request.organization_name, request.repository_name);
        let writer = app
            .code_writer(ConversationRepository {
                installation_id: &installation_id,
                organization_name: &request.organization_name,
                repository_name: &request.repository_name,
            })
            .await
            .map_err(|error| error.to_string())?;

        let default_branch = writer
            .default_branch_name()
            .await
            .map_err(|error| error.to_string())?;
        if !default_branch.is_empty() && request.branch_name.eq_ignore_ascii_case(&default_branch) {
            return Err(format!(
                "\"{}\" is the default branch of {full_name}, and chat may never commit to it. Use open_code_pull_request instead so a human reviews the change before it lands.",
                request.branch_name
            ));
        }
        let branch = writer
            .branch(&request.branch_name)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| {
                format!(
                    "Branch \"{}\" does not exist in {full_name}. Use open_code_pull_request to create a new branch, or name an existing one.",
                    request.branch_name
                )
            })?;
        if branch.is_protected {
            return Err(format!(
                "Branch \"{}\" is protected in {full_name}, so chat may not commit to it. Use open_code_pull_request instead.",
                request.branch_name
            ));
        }

        let files = to_host_file_writes(&request.changes);
        let commit = writer
            .commit_files(&request.branch_name, &request.commit_message, &files, &[])
            .await
            .map_err(|error| error.to_string())?;

        Ok(BranchCommitResult {
            branch_name: request.branch_name.clone(),
            commit_sha: commit.commit_sha,
            commit_url: (!commit.html_url.is_empty()).then_some(commit.html_url),
        })
    }

    async fn open_connection_api(
        &self,
        repository_id: Uuid,
        host_kind: CodeRepositoryType,
        full_name: &str,
    ) -> Result<CodeHostConnectionApi, String> {
        CodeHostConnectionApi::for_repository(
            Arc::clone(&self.service),
            Arc::clone(&self.transport),
            repository_id,
        )
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| {
            format!(
                "{full_name}'s connection to {} does not work now, so chat cannot write to it. Replace its access token on the repository's Settings page in Code.",
                host_kind.as_str()
            )
        })
    }

    async fn open_connection_pull_request(
        &self,
        request: &OpenPullRequestRequest,
        host_kind: CodeRepositoryType,
    ) -> Result<OpenedPullRequestResult, String> {
        let full_name = format!("{}/{}", request.organization_name, request.repository_name);
        let mut api = self
            .open_connection_api(request.repository_id, host_kind, &full_name)
            .await?;
        let host_default = api
            .default_branch_name()
            .await
            .map_err(|error| error.message)?;
        let base_branch = if host_default.trim().is_empty() {
            request.main_branch_name.as_str()
        } else {
            host_default.as_str()
        };

        let mut created_branch = None;
        for _ in 0..MAX_BRANCH_CREATE_ATTEMPTS {
            let candidate = build_ai_branch_name(&request.title);
            if api
                .create_branch(&candidate, base_branch)
                .await
                .map_err(|error| error.message)?
            {
                created_branch = Some(candidate);
                break;
            }
        }
        let branch_name = created_branch.ok_or_else(|| {
            format!("Could not create a fresh branch from \"{base_branch}\" in {full_name}.")
        })?;

        let files = to_host_file_writes(&request.changes);
        let commit = api
            .commit_files(&branch_name, &request.commit_message, &files, &[])
            .await
            .map_err(|error| error.message)?;
        let opened = api
            .open_pull_request(
                base_branch,
                &branch_name,
                &request.title,
                &request.description,
            )
            .await
            .map_err(|error| error.message)?;

        Ok(OpenedPullRequestResult {
            pull_request_number: opened.number,
            pull_request_url: opened.html_url,
            branch_name,
            commit_sha: commit.commit_sha,
        })
    }

    async fn commit_connection_branch(
        &self,
        request: &CommitToBranchRequest,
        host_kind: CodeRepositoryType,
    ) -> Result<BranchCommitResult, String> {
        let full_name = format!("{}/{}", request.organization_name, request.repository_name);
        let mut api = self
            .open_connection_api(request.repository_id, host_kind, &full_name)
            .await?;

        let default_branch = api
            .default_branch_name()
            .await
            .map_err(|error| error.message)?;
        if !default_branch.is_empty() && request.branch_name.eq_ignore_ascii_case(&default_branch) {
            return Err(format!(
                "\"{}\" is the default branch of {full_name}, and chat may never commit to it. Use open_code_pull_request instead so a human reviews the change before it lands.",
                request.branch_name
            ));
        }
        let branch = api
            .branch(&request.branch_name)
            .await
            .map_err(|error| error.message)?
            .ok_or_else(|| {
                format!(
                    "Branch \"{}\" does not exist in {full_name}. Use open_code_pull_request to create a new branch, or name an existing one.",
                    request.branch_name
                )
            })?;
        if branch.is_protected {
            return Err(format!(
                "Branch \"{}\" is protected in {full_name}, so chat may not commit to it. Use open_code_pull_request instead.",
                request.branch_name
            ));
        }

        let files = to_host_file_writes(&request.changes);
        let commit = api
            .commit_files(&request.branch_name, &request.commit_message, &files, &[])
            .await
            .map_err(|error| error.message)?;

        Ok(BranchCommitResult {
            branch_name: request.branch_name.clone(),
            commit_sha: commit.commit_sha,
            commit_url: (!commit.html_url.is_empty()).then_some(commit.html_url),
        })
    }
}

#[async_trait]
impl CodeWriteBackend for AppCodeWriteBackend {
    async fn open_pull_request(
        &self,
        request: OpenPullRequestRequest,
    ) -> Result<OpenedPullRequestResult, String> {
        match CodeRepositoryType::read(Some(request.host_kind.as_str())) {
            CodeRepositoryType::GitHub => self.open_github_pull_request(&request).await,
            CodeRepositoryType::Git => Err(git_unsupported_message(
                &request.organization_name,
                &request.repository_name,
            )),
            host_kind => self.open_connection_pull_request(&request, host_kind).await,
        }
    }

    async fn commit_to_branch(
        &self,
        request: CommitToBranchRequest,
    ) -> Result<BranchCommitResult, String> {
        match CodeRepositoryType::read(Some(request.host_kind.as_str())) {
            CodeRepositoryType::GitHub => self.commit_github_branch(&request).await,
            CodeRepositoryType::Git => Err(git_unsupported_message(
                &request.organization_name,
                &request.repository_name,
            )),
            host_kind => self.commit_connection_branch(&request, host_kind).await,
        }
    }
}

/// Maps either Node's canonical `DataSecurityResponseAction` display strings (`"Block public access"`)
/// or Ask AI's normalized kebab-case names (`"block-public-access"`, `"enable-versioning"`, etc.)
/// to [`ResponseAction`].
pub fn parse_response_action(raw: &str) -> Result<ResponseAction, String> {
    if let Some(exact) = ResponseAction::parse(raw.trim()) {
        return Ok(exact);
    }
    let normalized = raw.trim().to_ascii_lowercase().replace([' ', '_'], "-");
    match normalized.as_str() {
        "block-public-access" => Ok(ResponseAction::BlockPublicAccess),
        "revoke-sharing" | "disable-public-snapshot" => Ok(ResponseAction::RevokeSharing),
        "turn-on-versioning" | "enable-versioning" => Ok(ResponseAction::TurnOnVersioning),
        "turn-on-soft-delete" => Ok(ResponseAction::TurnOnSoftDelete),
        "turn-off-object-acls" => Ok(ResponseAction::TurnOffObjectAcls),
        "turn-on-uniform-access" => Ok(ResponseAction::TurnOnUniformAccess),
        "require-secure-transfer" | "enforce-tls" => Ok(ResponseAction::RequireSecureTransfer),
        "turn-on-point-in-time-recovery" | "enable-backup" => {
            Ok(ResponseAction::TurnOnPointInTimeRecovery)
        }
        other => Err(format!(
            "Unsupported Data Security cloud response action '{other}'. Supported actions: Block public access, Revoke sharing, Turn on versioning, Turn on soft delete, Turn off object ACLs, Turn on uniform access, Require secure transfer, Turn on point-in-time recovery."
        )),
    }
}

/// Live `ou-domain-platform`-backed implementation of [`DataStoreResponseBackend`].
#[derive(Clone)]
pub struct AppDataStoreResponseBackend {
    pool: PgPool,
    service: Arc<PgService>,
    clouds: Arc<Clouds>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
}

impl fmt::Debug for AppDataStoreResponseBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppDataStoreResponseBackend")
            .finish_non_exhaustive()
    }
}

impl AppDataStoreResponseBackend {
    /// Constructs a live cloud responder using `clouds` and the installation's encryption secret.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        clouds: Arc<Clouds>,
        encryption_secret: String,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        Self {
            pool,
            service,
            clouds,
            encryption_secret,
            previous_encryption_secret,
        }
    }

    /// Constructs a live cloud responder from the process [`EnvSource`].
    pub fn from_env(
        pool: PgPool,
        service: Arc<PgService>,
        env: &EnvSource,
    ) -> Result<Self, String> {
        let clouds = Clouds::new(Arc::new(env.clone())).map_err(|error| {
            format!("Could not initialize cloud client for Data Security responses: {error}")
        })?;
        Ok(Self::new(
            pool,
            service,
            Arc::new(clouds),
            keys::encryption_secret(env),
            env.previous_encryption_secret(),
        ))
    }
}

#[async_trait]
impl DataStoreResponseBackend for AppDataStoreResponseBackend {
    async fn execute_response(
        &self,
        request: DataStoreResponseRequest,
    ) -> Result<DataStoreResponseResult, String> {
        let action = parse_response_action(&request.action)?;
        let outcome = run_data_security_response(RunResponseInput {
            pool: &self.pool,
            service: &self.service,
            clouds: &self.clouds,
            encryption_secret: &self.encryption_secret,
            previous_encryption_secret: self.previous_encryption_secret.as_deref(),
            project_id: request.project_id,
            data_store_id: request.data_store_id,
            action,
            user_id: request.user_id.as_deref(),
            data_security_issue_id: request.data_security_issue_id,
            now: Utc::now(),
        })
        .await
        .map_err(|error| error.to_string())?;

        Ok(DataStoreResponseResult {
            action: action.as_str().to_string(),
            summary: outcome.summary,
            undo_instructions: None,
        })
    }
}

/// Live `ou-domain-platform`-backed implementation of [`DataSecurityProposalBackend`] (`A4-T8-02`).
#[derive(Clone)]
pub struct AppDataSecurityProposalBackend {
    pool: PgPool,
    service: Arc<PgService>,
    clickhouse: Option<ClickHouseClient>,
    code_tasks: Option<Arc<ou_ai::code_task::CodeTaskApiState>>,
    clouds: Option<Arc<Clouds>>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    dashboard_url: DashboardUrl,
}

impl fmt::Debug for AppDataSecurityProposalBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppDataSecurityProposalBackend")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field("has_code_tasks", &self.code_tasks.is_some())
            .field("has_clouds", &self.clouds.is_some())
            .finish_non_exhaustive()
    }
}

impl AppDataSecurityProposalBackend {
    /// Constructs a proposal decision backend delegating directly to
    /// `ou_domain_platform::data_security::ai::proposal_actions`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        clickhouse: Option<ClickHouseClient>,
        code_tasks: Option<Arc<ou_ai::code_task::CodeTaskApiState>>,
        clouds: Option<Arc<Clouds>>,
        encryption_secret: String,
        previous_encryption_secret: Option<String>,
        dashboard_url: DashboardUrl,
    ) -> Self {
        Self {
            pool,
            service,
            clickhouse,
            code_tasks,
            clouds,
            encryption_secret,
            previous_encryption_secret,
            dashboard_url,
        }
    }

    fn parse_result(
        proposal_id: Uuid,
        value: Value,
    ) -> Result<DataSecurityProposalDecisionResult, String> {
        let status = value
            .get("status")
            .and_then(Value::as_str)
            .ok_or_else(|| "Data Security proposal action returned no status.".to_string())?
            .to_string();
        let waits_for_second_approval = value
            .get("waitsForSecondApproval")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(DataSecurityProposalDecisionResult {
            proposal_id,
            status,
            waits_for_second_approval,
        })
    }
}

#[async_trait]
impl DataSecurityProposalBackend for AppDataSecurityProposalBackend {
    async fn approve_proposal(
        &self,
        request: ApproveDataSecurityProposalRequest,
    ) -> Result<DataSecurityProposalDecisionResult, String> {
        let press = Press {
            service: &self.service,
            pool: &self.pool,
            clickhouse: self.clickhouse.as_ref(),
            props: &request.props,
            project_id: request.project_id,
            now: Utc::now(),
            code_tasks: self.code_tasks.as_deref(),
            clouds: self.clouds.as_deref(),
            secrets: (
                self.encryption_secret.as_str(),
                self.previous_encryption_secret.as_deref(),
            ),
            dashboard: &self.dashboard_url,
        };
        let value = approve_data_security_proposal(
            &press,
            &ApproveAsk {
                proposal_id: json!(request.proposal_id.to_string()),
                expected_plan_fingerprint: request.expected_plan_fingerprint.map(Value::String),
                expected_approval_step: None,
                changes: None,
            },
        )
        .await
        .map_err(|error| error.to_string())?;
        Self::parse_result(request.proposal_id, value)
    }

    async fn dismiss_proposal(
        &self,
        request: DismissDataSecurityProposalRequest,
    ) -> Result<DataSecurityProposalDecisionResult, String> {
        let press = Press {
            service: &self.service,
            pool: &self.pool,
            clickhouse: self.clickhouse.as_ref(),
            props: &request.props,
            project_id: request.project_id,
            now: Utc::now(),
            code_tasks: self.code_tasks.as_deref(),
            clouds: self.clouds.as_deref(),
            secrets: (
                self.encryption_secret.as_str(),
                self.previous_encryption_secret.as_deref(),
            ),
            dashboard: &self.dashboard_url,
        };
        let value = dismiss_data_security_proposal(
            &press,
            &json!(request.proposal_id.to_string()),
            Some(&Value::String(request.reason)),
        )
        .await
        .map_err(|error| error.to_string())?;
        Self::parse_result(request.proposal_id, value)
    }
}

/// Installs all four process-wide `ou-ai` toolbox startup backends (`DocsToolReader`,
/// `CodeWriteBackend`, `DataStoreResponseBackend`, `DataSecurityProposalBackend`). Safe to call
/// repeatedly: each `OnceLock` keeps its first installation.
pub fn install_ai_toolbox_backends(
    app_files_dir: &Path,
    pool: PgPool,
    service: Arc<PgService>,
    env: &EnvSource,
    block_private_addresses: bool,
    github_app: Option<Arc<GitHubApp>>,
) {
    install_ai_toolbox_backends_with_data_security(
        app_files_dir,
        pool,
        service,
        None,
        None,
        env,
        block_private_addresses,
        github_app,
    );
}

/// Same as [`install_ai_toolbox_backends`], wiring ClickHouse and `CodeTaskApiState` into the
/// Data Security AI proposal backend (`A4-T8-02`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn install_ai_toolbox_backends_with_data_security(
    app_files_dir: &Path,
    pool: PgPool,
    service: Arc<PgService>,
    clickhouse: Option<ClickHouseClient>,
    code_tasks: Option<Arc<ou_ai::code_task::CodeTaskApiState>>,
    env: &EnvSource,
    block_private_addresses: bool,
    github_app: Option<Arc<GitHubApp>>,
) {
    if let Some(docs) = McpDocs::from_app_files(app_files_dir) {
        install_docs_tool_reader(Arc::new(docs));
    } else {
        tracing::debug!(
            app_dir = %app_files_dir.display(),
            "Ask AI docs reader not installed: image has no docs nav under FeatureSet/Docs"
        );
    }

    install_code_write_backend(Arc::new(AppCodeWriteBackend::guarded(
        pool.clone(),
        Arc::clone(&service),
        block_private_addresses,
        github_app,
    )));

    let clouds = match Clouds::new(Arc::new(env.clone())) {
        Ok(clouds) => Some(Arc::new(clouds)),
        Err(error) => {
            tracing::warn!(%error, "Ask AI Data Security cloud client unavailable");
            None
        }
    };
    let encryption_secret = keys::encryption_secret(env);
    let previous_encryption_secret = env.previous_encryption_secret();

    if let Some(clouds_ref) = &clouds {
        install_data_store_response_backend(Arc::new(AppDataStoreResponseBackend::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::clone(clouds_ref),
            encryption_secret.clone(),
            previous_encryption_secret.clone(),
        )));
    } else {
        tracing::warn!("Ask AI Data Security cloud response backend not installed");
    }

    install_data_security_proposal_backend(Arc::new(AppDataSecurityProposalBackend::new(
        pool,
        service,
        clickhouse,
        code_tasks,
        clouds,
        encryption_secret,
        previous_encryption_secret,
        DashboardUrl::from_env(env),
    )));
}

#[cfg(test)]
mod tests {
    use ou_domain_platform::data_security::response::actions::ALL_RESPONSE_ACTIONS;

    use super::*;

    #[test]
    fn ai_branch_names_are_git_safe_prefixed_and_unique() {
        let a = build_ai_branch_name("Fix NullPointerException in Checkout / Cart!");
        let b = build_ai_branch_name("Fix NullPointerException in Checkout / Cart!");
        assert!(a.starts_with("oneuptime-ai/fix-nullpointerexception-in-checkout-car-"));
        assert_ne!(a, b);
        let fallback = build_ai_branch_name("!!!");
        assert!(fallback.starts_with("oneuptime-ai/change-"));
    }

    #[test]
    fn parse_response_action_accepts_canonical_node_names_and_kebab_aliases() {
        assert_eq!(
            parse_response_action("Block public access"),
            Ok(ResponseAction::BlockPublicAccess)
        );
        assert_eq!(
            parse_response_action("block-public-access"),
            Ok(ResponseAction::BlockPublicAccess)
        );
        assert_eq!(
            parse_response_action("Revoke sharing"),
            Ok(ResponseAction::RevokeSharing)
        );
        assert_eq!(
            parse_response_action("turn-on-versioning"),
            Ok(ResponseAction::TurnOnVersioning)
        );
        assert_eq!(
            parse_response_action("enable-versioning"),
            Ok(ResponseAction::TurnOnVersioning)
        );
        assert_eq!(
            parse_response_action("Turn on soft delete"),
            Ok(ResponseAction::TurnOnSoftDelete)
        );
        assert_eq!(
            parse_response_action("Turn off object ACLs"),
            Ok(ResponseAction::TurnOffObjectAcls)
        );
        assert_eq!(
            parse_response_action("Turn on uniform access"),
            Ok(ResponseAction::TurnOnUniformAccess)
        );
        assert_eq!(
            parse_response_action("Require secure transfer"),
            Ok(ResponseAction::RequireSecureTransfer)
        );
        assert_eq!(
            parse_response_action("enforce-tls"),
            Ok(ResponseAction::RequireSecureTransfer)
        );
        assert_eq!(
            parse_response_action("Turn on point-in-time recovery"),
            Ok(ResponseAction::TurnOnPointInTimeRecovery)
        );
        assert_eq!(
            parse_response_action("enable-backup"),
            Ok(ResponseAction::TurnOnPointInTimeRecovery)
        );
        assert!(parse_response_action("drop-all-tables").is_err());

        // What Ask AI lets through is run, every action by its own name first.
        for action in ou_ai::toolbox::VALID_RESPONSE_ACTIONS {
            assert!(parse_response_action(action).is_ok(), "{action}");
        }
        for (action, name) in ALL_RESPONSE_ACTIONS
            .into_iter()
            .zip(ou_ai::toolbox::VALID_RESPONSE_ACTIONS)
        {
            assert_eq!(parse_response_action(name), Ok(action));
            assert_eq!(action.as_str().to_lowercase().replace(' ', "-"), *name);
        }
    }

    #[tokio::test]
    async fn app_data_security_proposal_backend_executes_proposals_and_enforces_two_person_approval(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));

        let project_id = Uuid::new_v4();
        let approver_one = Uuid::new_v4();
        let approver_two = Uuid::new_v4();
        let owner_user = Uuid::new_v4();
        let store_id = Uuid::new_v4();

        for (uid, email) in [
            (approver_one, "one@example.com"),
            (approver_two, "two@example.com"),
            (owner_user, "owner@example.com"),
        ] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name")
                   VALUES ($1, 1, $2, $2, 'Tester')"#,
            )
            .bind(uid)
            .bind(format!("{uid}-{email}"))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "Project" (
                   "_id", "version", "name", "slug", "requireTwoApprovalsForRiskierFixes"
               )
               VALUES ($1, 1, 'DS Proposal Project', $2, TRUE)"#,
        )
        .bind(project_id)
        .bind(format!("ds-prop-{project_id}"))
        .execute(&pool)
        .await?;
        let team_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Security Team', $3)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .bind(format!("team-{team_id}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" (
                   "_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation"
               )
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(owner_user)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DataStore" (
                   "_id", "version", "projectId", "name", "kind", "storeKey"
               )
               VALUES ($1, 1, $2, 'Users DB', 'Database', 'db:users')"#,
        )
        .bind(store_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let plan = json!({
            "dataStoreId": store_id.to_string(),
            "dataStoreName": "Users DB",
            "owners": [{
                "kind": "User",
                "id": owner_user.to_string(),
                "ref": "u1",
                "name": "Owner",
            }],
        });
        let proposal_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataSecurityAiProposal" (
                   "_id", "version", "projectId", "dataStoreId",
                   "kind", "work", "safety", "status", "title", "autonomy", "planKey", "planFingerprint", "riskScore", "plan"
               )
               VALUES ($1, 1, $2, $3, 'SetStoreOwners', 'Owners', 'ChangesAccess', 'Proposed', 'Assign DB owner', 'Suggest', 'pk-1', 'fp-1', 50, $4)"#,
        )
        .bind(proposal_id)
        .bind(project_id)
        .bind(store_id)
        .bind(&plan)
        .execute(&pool)
        .await?;

        let make_owner_props = |uid: Uuid| {
            let mut props =
                ou_db_pg::InteractionProps::for_user(uid.to_string(), Some(project_id.to_string()));
            props.user_tenant_access_permission.insert(
                project_id.to_string(),
                ou_db_pg::UserTenantAccessPermission {
                    permissions: vec![ou_db_pg::UserPermission::allow("ProjectOwner")],
                    is_sso_sign_in_awaited: false,
                },
            );
            props
        };

        let backend = AppDataSecurityProposalBackend::new(
            pool.clone(),
            Arc::clone(&service),
            None,
            None,
            None,
            "test-secret".to_string(),
            None,
            DashboardUrl::from_env(&EnvSource::from_pairs(Vec::<(String, String)>::new())),
        );

        // 1. First person approves riskier change -> waits for 2nd approval (NOT Applied yet).
        let first = backend
            .approve_proposal(ApproveDataSecurityProposalRequest {
                project_id,
                proposal_id,
                expected_plan_fingerprint: None,
                props: make_owner_props(approver_one),
            })
            .await?;
        assert_eq!(first.status, "Proposed");
        assert!(first.waits_for_second_approval);

        // 2. Same person tries to approve again -> refused by two-person rule!
        let same_err = backend
            .approve_proposal(ApproveDataSecurityProposalRequest {
                project_id,
                proposal_id,
                expected_plan_fingerprint: None,
                props: make_owner_props(approver_one),
            })
            .await
            .err()
            .ok_or("same person second approval must be rejected")?;
        assert!(same_err.contains("already approved"), "{same_err}");

        // 3. Second person approves -> executes apply_approved_action, moves status to Applied,
        //    and creates DataStoreOwnerUser!
        let second = backend
            .approve_proposal(ApproveDataSecurityProposalRequest {
                project_id,
                proposal_id,
                expected_plan_fingerprint: None,
                props: make_owner_props(approver_two),
            })
            .await?;
        assert_eq!(second.status, "Applied");
        assert!(!second.waits_for_second_approval);

        let owner_rows: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "DataStoreOwnerUser"
               WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(store_id)
        .bind(owner_user)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            owner_rows, 1,
            "proposal execution must create DataStoreOwnerUser"
        );

        // 4. Dismiss another proposal cleanly.
        let dismiss_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataSecurityAiProposal" (
                   "_id", "version", "projectId", "dataStoreId",
                   "kind", "work", "safety", "status", "title", "autonomy", "planKey", "planFingerprint", "riskScore", "plan"
               )
               VALUES ($1, 1, $2, $3, 'SetStoreOwners', 'Owners', 'ChangesWhoIsTold', 'Proposed', 'Dismiss me', 'Suggest', 'pk-2', 'fp-2', 20, $4)"#,
        )
        .bind(dismiss_id)
        .bind(project_id)
        .bind(store_id)
        .bind(&plan)
        .execute(&pool)
        .await?;
        let dismissed = backend
            .dismiss_proposal(DismissDataSecurityProposalRequest {
                project_id,
                proposal_id: dismiss_id,
                reason: "Not needed".to_string(),
                props: make_owner_props(approver_one),
            })
            .await?;
        assert_eq!(dismissed.status, "Dismissed");
        assert!(!dismissed.waits_for_second_approval);

        Ok(())
    }
}
