//! What AI fix tasks need before one is asked for, and whether the project has it (Node's
//! `CodeFixReadiness`): an LLM provider the agent may use and pay for, a repository to push
//! its fixes to, and a Runner online to pick the task up.
//!
//! Two pages ask, and both read the same checks, so they never tell different stories:
//!
//! - the project's (`POST /ai-readiness/code-fix`, [`build_ai_readiness_router`]): a
//!   repository connected at all, and any Runner online for the project's repositories;
//! - an exception's (`GET /telemetry-exception/ai-fix-readiness/:id`, answered where the
//!   exception is read as its reader may read it, `ou-analytics-api`): a repository the
//!   exception resolves to, and the Runner that repository works on.
//!
//! An exception's repository is the one its stack trace's files are in
//! ([`super::stack_repository`]), read from each connected repository's Git server; else the
//! one its service is named after; else the only one there is. A trace's files Node would
//! have read through the release's source maps are looked for as the trace names them.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use chrono::Utc;
use ou_base_api::AuthResolver;
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_telemetry::source_maps::{max_bytes_per_resolve, ResolvedStackFrame};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::access::{connection_summaries, Access, ConnectionState};
use super::file_owners::{owners_of_files, FileOwners, OwnersAsk, EXPLANATION_WAITS};
use super::gate::{CODE_FIX_AI_CREDITS_USED_UP_DETAIL, CODE_FIX_NO_LLM_PROVIDER_DETAIL};
use super::host::{RepositoryReaders, Tree};
use super::runners::{Decision, KeptOffReason, RepositoryRunnerFacts, RunnerChoice, RunnerStatus};
use super::source_links::{read_repository, ReadRepository};
use super::stack_repository::{
    candidate_paths, candidate_paths_of_frames, match_of, merge_candidate_paths, IndexedFiles,
};
use super::{answer, body_of, resolve, AUTHENTICATION_REQUIRED_MESSAGE};
use crate::billing::{AiBilling, AutoRechargeState};
use crate::stack_frame_enricher::{enrich, EnrichInput};
use crate::store::{
    provider_for_metered_agent_path, LlmProviderStore, ProjectAiRow, ProjectAiStore,
};

/// A Runner online, polling for tasks (the agent check's answer while one is).
const RUNNER_POLLING_DETAIL: &str = "Connected and polling for tasks.";

/// `RUNNER_ONLINE_CHECK_TITLE`.
pub const RUNNER_ONLINE_CHECK_TITLE: &str = "Runner online";

/// `RUNNER_TAKES_CODE_FIXES_CHECK_TITLE`: the agent check's name while what the repository
/// works on is online but takes no AI code fixes.
pub const RUNNER_TAKES_CODE_FIXES_CHECK_TITLE: &str = "Runner takes AI code fixes";

/// `NO_GLOBAL_RUNNER_ONLINE_DETAIL`.
pub const NO_GLOBAL_RUNNER_ONLINE_DETAIL: &str = "No global Runner is online to work in this repository. Pick one of your Runners for it in the repository's settings in Code, or try again once the global Runner is back.";

/// `GLOBAL_RUNNERS_TAKE_NO_CODE_FIXES_DETAIL`.
pub const GLOBAL_RUNNERS_TAKE_NO_CODE_FIXES_DETAIL: &str = "No global Runner online takes AI code fixes, so none can work in this repository: each runs an older release or has code fixes turned off. Pick one of your Runners for it in the repository's settings in Code, or ask your OneUptime administrator to let a global Runner take them.";

/// `GLOBAL_RUNNERS_OFF_FOR_REPOSITORY_DETAIL`.
pub const GLOBAL_RUNNERS_OFF_FOR_REPOSITORY_DETAIL: &str = "This project does not use global Runners, and this repository picks no Runner of its own. Pick one of your Runners for it in the repository's settings in Code, or turn global Runners on under Runbooks → Runners.";

/// `NO_RUNNER_ONLINE_FOR_PROJECT_DETAIL`.
pub const NO_RUNNER_ONLINE_FOR_PROJECT_DETAIL: &str = "No Runner is online to work in this project's repositories. Each repository works on the Runner it picks in its settings in Code; one that picks none works on the project's default Runner, or on a global Runner when the project has no default.";

/// `GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL`.
pub const GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL: &str = "AI works in a Forgejo, Gitea or Git repository on one of your own Runners, never a global one: the repository's access token is its connection's own. Pick one of your Runners in the repository's settings in Code.";

/// `GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL`.
pub const GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL: &str = "GitLab did not let OneUptime make a short-lived token for this repository, so AI works in it on one of your own Runners. Give its connection a token of someone with the Maintainer role and the api scope (GitLab self-managed, or GitLab.com Premium or Ultimate), or pick one of your Runners in the repository's settings in Code.";

/// `CODE_FIXES_TURNED_OFF_ON_HOST`: what the Runner's host set, and the two ways on.
const CODE_FIXES_TURNED_OFF_ON_HOST: &str = "does not take AI code fixes: ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false is set on its host. Remove that setting and restart the Runner, or pick another Runner in the repository's settings in Code.";

/// The repository check while a repository is connected (`getRepositoryConnectedCheck`).
const REPOSITORY_CONNECTED_DETAIL: &str = "Connected. The agent pushes its fixes there and opens a pull request where the repository's host has them.";

/// The repository check while none is.
const NO_REPOSITORY_CONNECTED_DETAIL: &str = "AI pushes its fixes to a repository and opens them as pull requests, so it needs one. Connect one in Code: through the GitHub App, or from GitLab, Forgejo, Gitea or any Git server.";

/// The exception's repository check while none resolved (`getAIFixReadinessAndRepository`).
pub const NO_REPOSITORY_RESOLVED_DETAIL: &str = "No connected repository could be matched to this exception — its stack-trace files were not found in any connected repository, no repository name matches the service, and the project has more than one repository. Connect the right repository in Code: through the GitHub App, or from GitLab, Forgejo, Gitea or any Git server.";

/// The same, when its stack trace names files and some repository's could not be read from its
/// Git server: it does not say they are in none of them.
pub const REPOSITORY_FILES_NOT_READ_DETAIL: &str = "No connected repository could be matched to this exception — its stack-trace files were not found in the connected repositories whose files OneUptime could read, and some could not be read from their Git servers; no repository name matches the service, and the project has more than one repository. Connect the right repository in Code: through the GitHub App, or from GitLab, Forgejo, Gitea or any Git server.";

/// How long the files of a project's repositories are read for, all together: past it, the
/// repository is told without them.
const TRACE_LOOKUP_TIMEOUT: Duration = Duration::from_secs(30);

/// How the repository of a run was found when neither the files of what it fixes nor the
/// service's name say so.
const STARTED_IN_REPOSITORY_EVIDENCE: &str = "The repository this task was started in";

/// The project readiness route's refusal of a caller who is not a person
/// (`AIReadinessAPI`).
const NOT_A_USER_MESSAGE: &str = "AI readiness requires a logged-in user session.";

/// The same route, asked without a project.
const PROJECT_REQUIRED_MESSAGE: &str = "Project ID is required (tenantid header).";

/// The same route, asked for a project the caller is not in.
const NO_ACCESS_TO_PROJECT_MESSAGE: &str = "You do not have access to this project.";

/// How many repositories with a connection of their own are read to tell whether one is
/// connected (`MAX_CONNECTION_REPOSITORIES_CHECKED`).
const CONNECTION_REPOSITORIES_CHECKED: i64 = 200;

/// One of the checks (`AIFixReadinessCheck`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReadinessCheck {
    /// `llmProvider`, `repositoryConnected`, `repositoryResolved` or `agentAvailable`.
    pub id: &'static str,
    pub ok: bool,
    pub title: String,
    pub detail: String,
    /// The agent check, failing for a known repository: which of Code's blockers it is.
    pub blocker: Option<Value>,
}

impl ReadinessCheck {
    fn new(
        id: &'static str,
        ok: bool,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            id,
            ok,
            title: title.into(),
            detail: detail.into(),
            blocker: None,
        }
    }

    /// As the pages read it.
    pub fn to_json(&self) -> Value {
        let mut check = Map::new();
        check.insert("id".to_string(), json!(self.id));
        check.insert("ok".to_string(), json!(self.ok));
        check.insert("title".to_string(), json!(self.title));
        check.insert("detail".to_string(), json!(self.detail));
        if let Some(blocker) = &self.blocker {
            check.insert("blocker".to_string(), blocker.clone());
        }
        Value::Object(check)
    }
}

/// The checks, in the order a person sets them up (`AIFixReadiness`).
#[derive(Debug, Clone, PartialEq)]
pub struct Readiness {
    pub checks: Vec<ReadinessCheck>,
}

impl Readiness {
    /// The titles of the checks that are not met, in their order: what a task cannot start
    /// for.
    pub fn missing_titles(&self) -> Vec<&str> {
        self.checks
            .iter()
            .filter(|check| !check.ok)
            .map(|check| check.title.as_str())
            .collect()
    }

    /// Every check passes.
    pub fn is_ready(&self) -> bool {
        self.checks.iter().all(|check| check.ok)
    }

    /// `{ ready, checks }`, as the pages read it.
    pub fn to_json(&self) -> Value {
        json!({
            "ready": self.is_ready(),
            "checks": self.checks.iter().map(ReadinessCheck::to_json).collect::<Vec<_>>(),
        })
    }
}

/// What the LLM provider check found (`getLlmProviderCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProviderVerdict {
    /// No provider the agent may use.
    None,
    /// A provider paid from the project's AI credits, which are used up and will not be
    /// recharged before the first call.
    CreditsUsedUp,
    /// One it may use.
    Usable {
        name: String,
        is_global: bool,
        is_metered: bool,
    },
}

/// `CodeFixReadiness.getLlmProviderCheck`'s finding: the provider an agent's metered calls
/// use (`getLlmProviderForMeteredAgentPath`), and, when the project pays for it from its AI
/// credits, whether they are used up. `project` is the project's row when the caller has
/// read it; else it is read when it is needed.
pub(crate) async fn llm_provider_verdict(
    providers: &dyn LlmProviderStore,
    projects: &dyn ProjectAiStore,
    billing: &AiBilling,
    project_id: Uuid,
    project: Option<&ProjectAiRow>,
) -> Result<ProviderVerdict, DbError> {
    let Some(provider) = provider_for_metered_agent_path(providers, project_id).await? else {
        return Ok(ProviderVerdict::None);
    };
    let is_global = provider.is_global_llm;
    let is_costed = provider.cost_per_million_tokens_in_usd_cents.unwrap_or(0) > 0;
    let is_metered = is_global && is_costed && billing.is_billing_enabled();
    if is_metered {
        let read;
        let project = match project {
            Some(project) => Some(project),
            None => {
                read = projects.project_ai_row(project_id).await?;
                read.as_ref()
            }
        };
        let is_used_up = match project {
            None => true,
            Some(project) => {
                project.ai_current_balance_in_usd_cents <= 0
                    && billing.auto_recharge_state(project_id, project).await
                        != AutoRechargeState::Ready
            }
        };
        if is_used_up {
            return Ok(ProviderVerdict::CreditsUsedUp);
        }
    }
    Ok(ProviderVerdict::Usable {
        name: provider
            .name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "LLM provider".to_string()),
        is_global,
        is_metered,
    })
}

/// Why nothing can do a repository's work now, as Code says it
/// (`getRepositoryRunnerBlocker`), or None while something can.
pub(crate) fn runner_blocker(status: &RunnerStatus) -> Option<Value> {
    let message = describe_runner_status(status)?;
    let kind = if status.is_project_runner() {
        if status.takes_no_code_fixes {
            "RunnerTakesNoCodeFixes"
        } else {
            "RunnerNotOnline"
        }
    } else if status.decision == Decision::NoRunner {
        "GlobalRunnersOff"
    } else if status.needs_own_runner_for_its_token {
        "RepositoryTokenNeedsOwnRunner"
    } else if status.takes_no_code_fixes {
        "GlobalRunnersTakeNoCodeFixes"
    } else {
        "NoAgent"
    };
    let mut blocker = Map::new();
    blocker.insert("type".to_string(), json!(kind));
    blocker.insert("message".to_string(), json!(message));
    if let Some(name) = status
        .runner_name
        .as_ref()
        .filter(|_| status.is_project_runner())
    {
        blocker.insert("runnerName".to_string(), json!(name));
    }
    Some(Value::Object(blocker))
}

/// `describeRepositoryRunnerStatus`: why nothing can do the repository's work now.
fn describe_runner_status(status: &RunnerStatus) -> Option<String> {
    if status.is_online {
        return None;
    }
    let name = status.runner_name.as_deref();
    Some(match status.decision {
        Decision::Custom(_) => {
            let runner = name.map_or_else(
                || "The Runner".to_string(),
                |name| format!("The Runner \"{name}\""),
            );
            if status.takes_no_code_fixes {
                format!("{runner} this repository picks {CODE_FIXES_TURNED_OFF_ON_HOST}")
            } else {
                format!("{runner} this repository picks is not online. Check that its container is running, or pick another Runner in the repository's settings in Code.")
            }
        }
        Decision::ProjectDefault(_) => {
            if status.takes_no_code_fixes {
                let runner = name.map_or_else(
                    || "The project's default Runner, which this repository works on,".to_string(),
                    |name| format!("The project's default Runner, \"{name}\", which this repository works on,"),
                );
                format!("{runner} {CODE_FIXES_TURNED_OFF_ON_HOST}")
            } else {
                let runner = name.map_or_else(
                    || "The project's default Runner".to_string(),
                    |name| format!("The project's default Runner, \"{name}\","),
                );
                format!("{runner} which this repository works on, is not online. Check that its container is running, or pick another Runner in the repository's settings in Code.")
            }
        }
        Decision::Global => {
            if status.needs_own_runner_for_its_token {
                match status.kept_off_reason {
                    Some(KeptOffReason::TokenNotMinted) => {
                        GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL.to_string()
                    }
                    Some(KeptOffReason::ConnectionToken) | None => {
                        GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL.to_string()
                    }
                }
            } else if status.takes_no_code_fixes {
                GLOBAL_RUNNERS_TAKE_NO_CODE_FIXES_DETAIL.to_string()
            } else {
                NO_GLOBAL_RUNNER_ONLINE_DETAIL.to_string()
            }
        }
        Decision::NoRunner => GLOBAL_RUNNERS_OFF_FOR_REPOSITORY_DETAIL.to_string(),
    })
}

/// What the checks read (Node's `CodeFixReadiness`, with the exception's repository
/// resolution of `TelemetryExceptionService.getAIFixReadinessAndRepository`).
#[derive(Clone)]
pub struct CodeFixReadiness {
    db: Arc<PgService>,
    pool: PgPool,
    projects: Arc<dyn ProjectAiStore>,
    providers: Arc<dyn LlmProviderStore>,
    billing: AiBilling,
    keeps_connection_tokens_off_global_runners: bool,
    /// What the repositories' files are read with: none looks for no trace's files.
    readers: Option<RepositoryReaders>,
}

/// Nothing of the stores is printed.
impl std::fmt::Debug for CodeFixReadiness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeFixReadiness")
            .field(
                "keeps_connection_tokens_off_global_runners",
                &self.keeps_connection_tokens_off_global_runners,
            )
            .finish_non_exhaustive()
    }
}

/// A repository an exception resolved to (`ResolvedFixRepository`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedRepository {
    id: Uuid,
    organization_name: String,
    repository_name: String,
}

/// A repository AI can work in, as resolution reads it (`ResolvableRepository`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvableRepository {
    pub id: Uuid,
    pub name: String,
    pub organization_name: String,
    pub repository_name: String,
}

impl ResolvableRepository {
    /// It, as found by `method`: no folder of it is known.
    fn resolution(&self, method: &'static str, evidence: String) -> RepositoryResolution {
        RepositoryResolution {
            id: self.id,
            organization_name: self.organization_name.clone(),
            repository_name: self.repository_name.clone(),
            method,
            evidence,
            folder: None,
        }
    }
}

impl CodeFixReadiness {
    /// The checks: `db` and `pool` read the project's repositories and Runners as OneUptime
    /// itself, `projects`, `providers` and `billing` its AI. Global Runners stay out of a
    /// repository reached through its connection's own token while
    /// `keeps_connection_tokens_off_global_runners` (`BILLING_ENABLED`, or
    /// `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY`).
    pub fn new(
        db: Arc<PgService>,
        pool: PgPool,
        projects: Arc<dyn ProjectAiStore>,
        providers: Arc<dyn LlmProviderStore>,
        billing: AiBilling,
        keeps_connection_tokens_off_global_runners: bool,
    ) -> Self {
        Self {
            db,
            pool,
            projects,
            providers,
            billing,
            keeps_connection_tokens_off_global_runners,
            readers: None,
        }
    }

    /// Looks for an exception's stack-trace files in its project's repositories, read with
    /// `readers`.
    #[must_use]
    pub fn with_readers(mut self, readers: RepositoryReaders) -> Self {
        self.readers = Some(readers);
        self
    }

    fn runners(&self) -> RunnerChoice<'_> {
        RunnerChoice {
            pool: &self.pool,
            keeps_connection_tokens_off_global_runners: self
                .keeps_connection_tokens_off_global_runners,
            now: Utc::now(),
        }
    }

    /// `CodeFixReadiness.getProjectReadiness`: a repository connected, a provider, and a
    /// Runner online for the project's repositories, in that order.
    pub async fn project_readiness(&self, project_id: Uuid) -> Result<Readiness, DbError> {
        let repository = self.repository_connected_check(project_id).await?;
        let llm = self.llm_provider_check(project_id).await?;
        let agent = self.agent_check(project_id, None).await?;
        Ok(Readiness {
            checks: vec![repository, llm, agent],
        })
    }

    /// The exception's readiness (`TelemetryExceptionService.getAIFixReadiness`), for an
    /// exception of `project_id` its reader read: a provider, the repository its `trace` and
    /// its service resolve to, and the Runner that repository works on.
    pub async fn exception_readiness(
        &self,
        project_id: Uuid,
        trace: ExceptionTrace<'_>,
    ) -> Result<Readiness, DbError> {
        self.exception_readiness_and_repository(project_id, trace)
            .await
            .map(|(readiness, _)| readiness)
    }

    /// [`Self::exception_readiness`], with the repository the exception resolved to
    /// (`getAIFixReadinessAndRepository`): a fix is queued on it.
    pub async fn exception_readiness_and_repository(
        &self,
        project_id: Uuid,
        trace: ExceptionTrace<'_>,
    ) -> Result<(Readiness, Option<Uuid>), DbError> {
        let llm = self.llm_provider_check(project_id).await?;
        let service_name = match trace.service_id {
            Some(service_id) => self.service_name(service_id).await?,
            None => None,
        };
        let (repository_check, repository) = match self
            .resolve_repository(project_id, &trace, service_name.as_deref())
            .await
        {
            Ok(resolved) => resolved,
            Err(error) => {
                let reason = match &error {
                    DbError::Database(detail) => {
                        tracing::error!(error = %detail, "reading the repositories an exception may resolve to failed");
                        "unknown error".to_string()
                    }
                    other => other.to_string(),
                };
                let check = ReadinessCheck::new(
                    "repositoryResolved",
                    false,
                    "Repository resolved",
                    format!("Could not check the connected repositories: {reason}"),
                );
                (check, None)
            }
        };
        let agent = self
            .agent_check(project_id, repository.as_ref().map(|(_, facts)| facts))
            .await?;
        Ok((
            Readiness {
                checks: vec![llm, repository_check, agent],
            },
            repository.map(|(id, _)| id),
        ))
    }

    /// [`Self::exception_readiness_and_repository`] for a fix in the repository a person picked
    /// (`getAIFixReadinessAndRepository` with `codeRepositoryId`): nothing is resolved, and a
    /// repository that is not the project's resolves to none.
    pub async fn exception_readiness_in_repository(
        &self,
        project_id: Uuid,
        picked: Uuid,
    ) -> Result<(Readiness, Option<Uuid>), DbError> {
        let llm = self.llm_provider_check(project_id).await?;
        let names = sqlx::query(
            r#"SELECT "organizationName", "repositoryName" FROM "CodeRepository"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(picked)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        let (repository_check, repository) = match names {
            Some(row) => {
                let text = |column: &str| {
                    row.try_get::<Option<String>, _>(column)
                        .map(Option::unwrap_or_default)
                        .map_err(failed)
                };
                let check = ReadinessCheck::new(
                    "repositoryResolved",
                    true,
                    format!(
                        "Repository resolved: {}/{}",
                        text("organizationName")?,
                        text("repositoryName")?
                    ),
                    "",
                );
                let facts = self.repository_runner_facts(project_id, picked).await?;
                (check, facts.map(|facts| (picked, facts)))
            }
            None => (
                ReadinessCheck::new(
                    "repositoryResolved",
                    false,
                    "Repository resolved",
                    NO_REPOSITORY_RESOLVED_DETAIL,
                ),
                None,
            ),
        };
        let agent = self
            .agent_check(project_id, repository.as_ref().map(|(_, facts)| facts))
            .await?;
        Ok((
            Readiness {
                checks: vec![llm, repository_check, agent],
            },
            repository.map(|(id, _)| id),
        ))
    }

    /// `CodeFixReadiness.getLlmProviderCheck`.
    async fn llm_provider_check(&self, project_id: Uuid) -> Result<ReadinessCheck, DbError> {
        let verdict = llm_provider_verdict(
            self.providers.as_ref(),
            self.projects.as_ref(),
            &self.billing,
            project_id,
            None,
        )
        .await?;
        Ok(match verdict {
            ProviderVerdict::None => ReadinessCheck::new(
                "llmProvider",
                false,
                "LLM provider",
                CODE_FIX_NO_LLM_PROVIDER_DETAIL,
            ),
            ProviderVerdict::CreditsUsedUp => ReadinessCheck::new(
                "llmProvider",
                false,
                "LLM provider",
                CODE_FIX_AI_CREDITS_USED_UP_DETAIL,
            ),
            ProviderVerdict::Usable {
                name,
                is_global,
                is_metered,
            } => {
                let detail = if !is_global {
                    format!("Using \"{name}\", this project's own provider. Tasks run on your API key and consume no AI credits.")
                } else if is_metered {
                    format!("Using \"{name}\", the shared provider. Tasks are billed against this project's AI balance. Add your own provider in Settings to use your API key instead.")
                } else {
                    format!("Using \"{name}\", a shared provider available to every project on this instance. No project provider is needed.")
                };
                ReadinessCheck::new("llmProvider", true, format!("LLM provider: {name}"), detail)
            }
        })
    }

    /// `CodeFixReadiness.getRepositoryConnectedCheck`: a repository AI can push to
    /// (`SubjectCodeFixRun.hasConnectedRepository`).
    async fn repository_connected_check(
        &self,
        project_id: Uuid,
    ) -> Result<ReadinessCheck, DbError> {
        let is_connected = self.has_connected_repository(project_id).await?;
        Ok(ReadinessCheck::new(
            "repositoryConnected",
            is_connected,
            "Code repository",
            if is_connected {
                REPOSITORY_CONNECTED_DETAIL
            } else {
                NO_REPOSITORY_CONNECTED_DETAIL
            },
        ))
    }

    /// One connected through the GitHub App, or one whose connection to its Git server is
    /// the project's and was not refused.
    async fn has_connected_repository(&self, project_id: Uuid) -> Result<bool, DbError> {
        let row = sqlx::query(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "CodeRepository"
                   WHERE "projectId" = $1 AND "repositoryHostedAt" = 'GitHub'
                     AND "gitHubAppInstallationId" IS NOT NULL AND "deletedAt" IS NULL
               ) AS "connected""#,
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await
        .map_err(failed)?;
        if row.try_get::<bool, _>("connected").map_err(failed)? {
            return Ok(true);
        }
        let rows = sqlx::query(
            r#"SELECT "_id" FROM "CodeRepository"
               WHERE "projectId" = $1 AND "codeRepositoryConnectionId" IS NOT NULL
                 AND "deletedAt" IS NULL
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(CONNECTION_REPOSITORIES_CHECKED)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let ids = rows
            .iter()
            .map(|row| row.try_get::<Uuid, _>("_id"))
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        if ids.is_empty() {
            return Ok(false);
        }
        let summaries = connection_summaries(&self.db, project_id, &ids).await?;
        Ok(summaries
            .values()
            .any(|summary| summary.state == ConnectionState::Connected))
    }

    /// `CodeFixReadiness.getAgentCheck`: for a known repository, whether what it works on is
    /// online and takes AI code fixes; before one is known, whether anything is online for
    /// the project's repositories.
    async fn agent_check(
        &self,
        project_id: Uuid,
        repository: Option<&RepositoryRunnerFacts>,
    ) -> Result<ReadinessCheck, DbError> {
        let runners = self.runners();
        let Some(repository) = repository else {
            let is_online = runners.is_any_runner_online_for_project(project_id).await?;
            return Ok(ReadinessCheck::new(
                "agentAvailable",
                is_online,
                RUNNER_ONLINE_CHECK_TITLE,
                if is_online {
                    RUNNER_POLLING_DETAIL
                } else {
                    NO_RUNNER_ONLINE_FOR_PROJECT_DETAIL
                },
            ));
        };
        let status = runners
            .status_for_repository(project_id, repository)
            .await?;
        if let Some(blocker) = runner_blocker(&status) {
            let message = blocker
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let title = if status.takes_no_code_fixes {
                RUNNER_TAKES_CODE_FIXES_CHECK_TITLE
            } else {
                RUNNER_ONLINE_CHECK_TITLE
            };
            return Ok(ReadinessCheck {
                blocker: Some(blocker),
                ..ReadinessCheck::new("agentAvailable", false, title, message)
            });
        }
        let title = if status.is_project_runner() {
            format!(
                "Runner online: {}",
                status.runner_name.as_deref().unwrap_or("Runner")
            )
        } else {
            "Global Runner online".to_string()
        };
        Ok(ReadinessCheck::new(
            "agentAvailable",
            true,
            title,
            RUNNER_POLLING_DETAIL,
        ))
    }

    /// The name of the service `service_id`, when it is one (an exception's `primaryEntityId`
    /// may name a host or a cluster instead).
    async fn service_name(&self, service_id: Uuid) -> Result<Option<String>, DbError> {
        let row = sqlx::query(
            r#"SELECT "name" FROM "Service" WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(service_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.map(|row| row.try_get::<Option<String>, _>("name"))
            .transpose()
            .map(Option::flatten)
            .map_err(failed)
    }

    /// The repository check of an exception, and the repository it resolved to with its
    /// Runner facts (`resolveRepositoryForException`): the one its stack trace's files are
    /// in, else the one its service is named after, else the only one AI can work in.
    async fn resolve_repository(
        &self,
        project_id: Uuid,
        trace: &ExceptionTrace<'_>,
        service_name: Option<&str>,
    ) -> Result<(ReadinessCheck, Option<(Uuid, RepositoryRunnerFacts)>), DbError> {
        let resolvable = self.resolvable_repositories(project_id).await?;
        let (found, is_unread) = self
            .repository_of_trace(project_id, trace, &resolvable)
            .await?;
        let by_trace = found
            .and_then(|found| {
                resolvable
                    .iter()
                    .find(|repository| repository.id == found.id)
            })
            .map(resolved);
        let Some(resolved) =
            by_trace.or_else(|| resolve_without_stack_trace(service_name, &resolvable))
        else {
            let check = ReadinessCheck::new(
                "repositoryResolved",
                false,
                "Repository resolved",
                if is_unread {
                    REPOSITORY_FILES_NOT_READ_DETAIL
                } else {
                    NO_REPOSITORY_RESOLVED_DETAIL
                },
            );
            return Ok((check, None));
        };
        let facts = self
            .repository_runner_facts(project_id, resolved.id)
            .await?;
        let check = ReadinessCheck::new(
            "repositoryResolved",
            true,
            format!(
                "Repository resolved: {}/{}",
                resolved.organization_name, resolved.repository_name
            ),
            "",
        );
        Ok((check, facts.map(|facts| (resolved.id, facts))))
    }

    /// The one of `resolvable` the files a stack trace names are in, on its main branch, with
    /// the ends of their paths found there; and whether some repository's files could not be
    /// looked through for them. A minified trace's files are first those its release's source
    /// maps name (`enrichStackTrace`), then those it reported.
    async fn repository_of_trace(
        &self,
        project_id: Uuid,
        trace: &ExceptionTrace<'_>,
        resolvable: &[ResolvableRepository],
    ) -> Result<(Option<TraceRepository>, bool), DbError> {
        if resolvable.is_empty() {
            return Ok((None, false));
        }
        let reported = candidate_paths(trace.stack_trace.unwrap_or_default());
        let candidates = match self.resolved_frames(project_id, trace).await {
            Some(frames) => merge_candidate_paths(&candidate_paths_of_frames(&frames), &reported),
            None => reported,
        };
        repository_of_candidates(
            &self.db,
            self.readers.as_ref(),
            project_id,
            &candidates,
            resolvable,
        )
        .await
    }

    /// Who owns the files an exception's stack trace names (`resolveForException`), as the
    /// repositories that `props` may read say: none when nobody can be named in the time a
    /// person waits. A minified trace's files are those its release's source maps name.
    pub async fn owners_of_trace(
        &self,
        project_id: Uuid,
        trace: ExceptionTrace<'_>,
        service_name: Option<&str>,
        props: &InteractionProps,
    ) -> Option<FileOwners> {
        let readers = self.readers.as_ref()?;
        let paths = match self.resolved_frames(project_id, &trace).await {
            Some(frames) => candidate_paths_of_frames(&frames),
            None => candidate_paths(trace.stack_trace.unwrap_or_default()),
        };
        let ask = OwnersAsk {
            project_id,
            paths: &paths,
            service_name,
            props,
            within: EXPLANATION_WAITS,
        };
        owners_of_files(readers, ask).await
    }

    /// `trace`'s frames resolved through the source maps uploaded for its release: none when it
    /// names no service or release, or when none of its frames resolves.
    async fn resolved_frames(
        &self,
        project_id: Uuid,
        trace: &ExceptionTrace<'_>,
    ) -> Option<Vec<ResolvedStackFrame>> {
        let stack_trace = trace.stack_trace.filter(|trace| !trace.is_empty())?;
        let service_id = trace.service_id?.to_string();
        if trace.last_seen_in_release.is_none() && trace.first_seen_in_release.is_none() {
            return None;
        }
        let told = enrich(
            Some(&self.pool),
            EnrichInput {
                project_id,
                service_id: Some(&service_id),
                service_version: trace.last_seen_in_release,
                fallback_service_version: trace.first_seen_in_release,
                stack_trace,
                include_snippets: false,
            },
            max_bytes_per_resolve(),
        )
        .await;
        told.is_resolved().then_some(told.frames)
    }

    /// `CodeRepositoryService.getResolvableRepositories`: every repository of the project AI
    /// can work in - one whose GitHub installation the project owns, or whose connection is
    /// the project's and was not refused - by id.
    async fn resolvable_repositories(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ResolvableRepository>, DbError> {
        resolvable_repositories(&self.db, &self.pool, project_id).await
    }

    /// [`Self::resolvable_repositories`], for the fixes a person asks for outside Code.
    pub(crate) async fn resolvable(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ResolvableRepository>, DbError> {
        self.resolvable_repositories(project_id).await
    }

    /// The repository a new fix resolves to (`CodeRepositoryService.resolveRepositoryForException`
    /// with an allowance): of the repositories AI can work in that `allowance` lets the fix
    /// use, the one its stack trace's files are in, else the one named like the service, else
    /// the only one. None when nothing resolves.
    pub(crate) async fn resolve_for_run(
        &self,
        project_id: Uuid,
        trace: ExceptionTrace<'_>,
        service_name: Option<&str>,
        allowance: &ou_code_host::allowance::CodeRepositoryAllowance,
    ) -> Result<Option<Uuid>, DbError> {
        Ok(self
            .resolve_for_run_with_evidence(project_id, trace, service_name, allowance)
            .await?
            .map(|resolved| resolved.id))
    }

    /// [`Self::resolve_for_run`], with how it resolved, as a Runner is told it.
    pub(crate) async fn resolve_for_run_with_evidence(
        &self,
        project_id: Uuid,
        trace: ExceptionTrace<'_>,
        service_name: Option<&str>,
        allowance: &ou_code_host::allowance::CodeRepositoryAllowance,
    ) -> Result<Option<RepositoryResolution>, DbError> {
        let resolvable = crate::code_fix::start_gate::keep_allowed(
            allowance,
            self.resolvable_repositories(project_id).await?,
        );
        if resolvable.is_empty() {
            return Ok(None);
        }
        let (found, _) = self
            .repository_of_trace(project_id, &trace, &resolvable)
            .await?;
        if let Some(resolution) = found.and_then(|found| found.resolution(&resolvable)) {
            return Ok(Some(resolution));
        }
        Ok(resolve_by_name_with_evidence(service_name, &resolvable))
    }

    /// How the code of an exception's run was found, as its Runner is told it: in the repository
    /// the run was started in, `repository_id`, else in the one it resolves to now
    /// ([`Self::resolve_for_run_with_evidence`]). None when nothing resolves, or when AI can no
    /// longer work in the run's own.
    pub(crate) async fn resolution_of_run(
        &self,
        project_id: Uuid,
        repository_id: Option<Uuid>,
        trace: ExceptionTrace<'_>,
        service_name: Option<&str>,
        allowance: &ou_code_host::allowance::CodeRepositoryAllowance,
    ) -> Result<Option<RepositoryResolution>, DbError> {
        let Some(repository_id) = repository_id else {
            return self
                .resolve_for_run_with_evidence(project_id, trace, service_name, allowance)
                .await;
        };
        let resolvable = self.resolvable_repositories(project_id).await?;
        let Some(own) = resolvable
            .iter()
            .find(|repository| repository.id == repository_id)
        else {
            return Ok(None);
        };
        let named = resolve_by_name_with_evidence(service_name, &resolvable)
            .filter(|named| named.id == repository_id)
            .unwrap_or_else(|| {
                own.resolution(
                    "only-repository",
                    STARTED_IN_REPOSITORY_EVIDENCE.to_string(),
                )
            });
        self.found_by_files(project_id, named, trace)
            .await
            .map(Some)
    }

    /// `found`, as found by the files `trace` names when that repository has them, with the
    /// folder they are in; as it was found when it has none of them.
    pub(crate) async fn found_by_files(
        &self,
        project_id: Uuid,
        found: RepositoryResolution,
        trace: ExceptionTrace<'_>,
    ) -> Result<RepositoryResolution, DbError> {
        let own = [ResolvableRepository {
            id: found.id,
            name: String::new(),
            organization_name: found.organization_name.clone(),
            repository_name: found.repository_name.clone(),
        }];
        let (by_files, _) = self.repository_of_trace(project_id, &trace, &own).await?;
        Ok(by_files
            .and_then(|by_files| by_files.resolution(&own))
            .unwrap_or(found))
    }

    /// What the agent check reads of the repository an exception resolved to.
    async fn repository_runner_facts(
        &self,
        project_id: Uuid,
        repository_id: Uuid,
    ) -> Result<Option<RepositoryRunnerFacts>, DbError> {
        let row = sqlx::query(
            r#"SELECT "runnerId", "isGlobalRunnerPicked", "repositoryHostedAt"
               FROM "CodeRepository"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(repository_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        row.map(|row| {
            Ok(RepositoryRunnerFacts {
                runner_id: row.try_get("runnerId")?,
                is_global_runner_picked: row.try_get("isGlobalRunnerPicked")?,
                repository_hosted_at: row.try_get("repositoryHostedAt")?,
                minted_token_refused_at: None,
            })
        })
        .transpose()
        .map_err(failed)
    }
}

/// An exception's stack trace, with what resolves a minified one through its source maps: the
/// service it is of and the releases it was last and first seen in
/// (`resolveRepositoryForException`'s `serviceId`, `serviceVersion` and `fallbackServiceVersion`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ExceptionTrace<'a> {
    /// The trace, as it was reported.
    pub stack_trace: Option<&'a str>,
    /// The service (or host, or cluster) it is of.
    pub service_id: Option<Uuid>,
    /// The release it was last seen in, and the one it was first seen in.
    pub last_seen_in_release: Option<&'a str>,
    pub first_seen_in_release: Option<&'a str>,
}

impl<'a> ExceptionTrace<'a> {
    /// A trace looked up as it was reported, with no release to resolve it in.
    pub fn reported(stack_trace: Option<&'a str>) -> Self {
        Self {
            stack_trace,
            ..Self::default()
        }
    }
}

/// `CodeRepositoryService.getResolvableRepositories`: every repository of the project AI can
/// work in - one whose GitHub installation the project owns, or whose connection is the
/// project's and was not refused - by id, read as OneUptime itself.
pub(crate) async fn resolvable_repositories(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<ResolvableRepository>, DbError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "organizationName", "repositoryName"
           FROM "CodeRepository"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(failed)?;
    let repositories = rows
        .iter()
        .map(|row| {
            let text = |column: &str| {
                row.try_get::<Option<String>, _>(column)
                    .map(Option::unwrap_or_default)
            };
            Ok(ResolvableRepository {
                id: row.try_get("_id")?,
                name: text("name")?,
                organization_name: text("organizationName")?,
                repository_name: text("repositoryName")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(failed)?;
    if repositories.is_empty() {
        return Ok(repositories);
    }
    let ids: Vec<Uuid> = repositories
        .iter()
        .map(|repository| repository.id)
        .collect();
    let summaries = connection_summaries(db, project_id, &ids).await?;
    Ok(repositories
        .into_iter()
        .filter(|repository| {
            summaries
                .get(&repository.id)
                .is_some_and(|summary| summary.state == ConnectionState::Connected)
        })
        .collect())
}

/// The files of some of a project's repositories, on their main branches.
#[derive(Debug, Clone)]
pub(crate) struct MainBranchTrees {
    /// How many of the repositories were looked for.
    pub(crate) asked: usize,
    /// The files of each whose files were read, by its id.
    pub(crate) trees: Vec<(Uuid, Tree)>,
}

/// The files of `repositories` on their main branches (`getTreePaths`), read with `readers`,
/// all of them within [`TRACE_LOOKUP_TIMEOUT`]: one whose files cannot be read is left out,
/// the others still count. None when reading them took longer.
pub(crate) async fn read_main_branch_trees(
    db: &PgService,
    readers: &RepositoryReaders,
    project_id: Uuid,
    repositories: &[ResolvableRepository],
) -> Result<Option<MainBranchTrees>, DbError> {
    let ids: Vec<Uuid> = repositories
        .iter()
        .map(|repository| repository.id)
        .collect();
    let repositories = Access {
        db,
        props: &InteractionProps::root(),
        project_id,
    }
    .readable_repositories_by_ids(&ids)
    .await?;
    let asked = repositories.len();
    let reading = async {
        let mut trees = Vec::with_capacity(asked);
        for repository in repositories {
            // One whose files cannot be read is left out: the others still count.
            match readers.reader(project_id, &repository).await {
                Ok(mut reader) => trees.extend(
                    read_repository(repository, &mut reader, None)
                        .await
                        .map(ReadRepository::into_tree),
                ),
                Err(error) => tracing::debug!("Could not read a repository's files: {error}"),
            }
        }
        trees
    };
    Ok(tokio::time::timeout(TRACE_LOOKUP_TIMEOUT, reading)
        .await
        .ok()
        .map(|trees| MainBranchTrees { asked, trees }))
}

/// The repository a stack trace's files were found in, by its id, with the ends of their
/// paths found there, in the trace's order (`matchedSuffixes`), and the folder they are in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TraceRepository {
    id: Uuid,
    matched: Vec<String>,
    folder: Option<String>,
}

impl TraceRepository {
    /// What it resolved, as Node says it (`resolveViaStackTrace`): `Matched <the ends of the
    /// paths> in <owner>/<name>`. None when it is not one of `resolvable`.
    fn resolution(&self, resolvable: &[ResolvableRepository]) -> Option<RepositoryResolution> {
        let repository = resolvable
            .iter()
            .find(|repository| repository.id == self.id)?;
        Some(RepositoryResolution {
            folder: self.folder.clone(),
            ..repository.resolution(
                "stack-trace",
                format!(
                    "Matched {} in {}/{}",
                    self.matched.join(", "),
                    repository.organization_name,
                    repository.repository_name
                ),
            )
        })
    }
}

/// The one of `resolvable` whose files on its main branch `candidates` are in, read with
/// `readers`, with the ends of their paths found there (`resolveViaStackTrace`); and whether
/// some repository's files could not be looked through for them. No reader looks through none.
async fn repository_of_candidates(
    db: &PgService,
    readers: Option<&RepositoryReaders>,
    project_id: Uuid,
    candidates: &[String],
    resolvable: &[ResolvableRepository],
) -> Result<(Option<TraceRepository>, bool), DbError> {
    // No file named: no reason to read any repository's files.
    if resolvable.is_empty() || candidates.is_empty() {
        return Ok((None, false));
    }
    let Some(readers) = readers else {
        return Ok((None, true));
    };
    // Cut short, what was read may name the wrong one: nothing is told by it.
    let Some(read) = read_main_branch_trees(db, readers, project_id, resolvable).await? else {
        return Ok((None, true));
    };
    let indexed: Vec<IndexedFiles> = read
        .trees
        .iter()
        .map(|(_, tree)| IndexedFiles::of(tree))
        .collect();
    let files: Vec<&IndexedFiles> = indexed.iter().collect();
    let found = match_of(candidates, &files).and_then(|found| {
        read.trees.get(found.index).map(|(id, _)| TraceRepository {
            id: *id,
            matched: found.matched,
            folder: found.folder,
        })
    });
    Ok((found, read.trees.len() < read.asked))
}

/// The one of `repositories` that the files `paths` are of (`resolveRepositoryForExceptionFix`),
/// looked for in their main branches with `readers`: the one that has them, else the one named
/// like the service. Never one merely because no other may be read.
pub(super) async fn repository_of_files(
    db: &PgService,
    readers: &RepositoryReaders,
    project_id: Uuid,
    paths: &[String],
    service_name: Option<&str>,
    repositories: &[ResolvableRepository],
) -> Result<Option<Uuid>, DbError> {
    let (found, _) =
        repository_of_candidates(db, Some(readers), project_id, paths, repositories).await?;
    Ok(found.map(|found| found.id).or_else(|| {
        resolve_by_name_with_evidence(service_name, repositories)
            .filter(|named| named.method == "name-match")
            .map(|named| named.id)
    }))
}

/// `CodeRepositoryService.resolveRepositoryForException` as `find_code_for_exception` asks it
/// (`CodeTools.ts`): of the project's repositories AI can work in, read as OneUptime itself, the
/// one whose files on its main branch `stack_trace` names - read with `readers`, the files of
/// `frames` first when the release's source maps resolved some of them - else the project's
/// only one. No service's name is matched, as the tool names none. None when nothing resolves.
/// Only what `readers` are held to is a candidate, and has its files read.
///
/// What it names is read as OneUptime: whoever asked may not read that repository, so the
/// answer is held to what they may read before they are told it.
pub async fn resolve_repository_for_exception(
    db: &PgService,
    readers: &RepositoryReaders,
    project_id: Uuid,
    stack_trace: &str,
    frames: &[ResolvedStackFrame],
) -> Result<Option<RepositoryResolution>, DbError> {
    let pool = db.primary_pool().ok_or_else(|| {
        DbError::Database(
            "Reading the repositories an exception may resolve to failed: no database pool"
                .to_string(),
        )
    })?;
    let mut resolvable = resolvable_repositories(db, pool, project_id).await?;
    resolvable.retain(|repository| readers.may_read(repository.id));
    let reported = candidate_paths(stack_trace);
    let candidates = match frames.iter().any(|frame| frame.resolved) {
        true => merge_candidate_paths(&candidate_paths_of_frames(frames), &reported),
        false => reported,
    };
    let (found, _) =
        repository_of_candidates(db, Some(readers), project_id, &candidates, &resolvable).await?;
    Ok(found
        .and_then(|found| found.resolution(&resolvable))
        .or_else(|| resolve_by_name_with_evidence(None, &resolvable)))
}

/// The repository named like the service among `repositories`, else the only one there is
/// (`resolveWithoutStackTrace`).
pub(crate) fn resolve_by_name(
    service_name: Option<&str>,
    repositories: &[ResolvableRepository],
) -> Option<Uuid> {
    resolve_without_stack_trace(service_name, repositories).map(|resolved| resolved.id)
}

/// A repository a fix or an exception resolved to, and how (`RepoResolution`), as a Runner and
/// the code tools are told it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryResolution {
    /// The repository.
    pub id: Uuid,
    /// Its owner's path, and its name on its host.
    pub organization_name: String,
    pub repository_name: String,
    /// `stack-trace`, `name-match` or `only-repository`.
    pub method: &'static str,
    /// How, in words: `Matched src/billing/charge.ts in acme/checkout`.
    pub evidence: String,
    /// The folder the files are in, when it was found by them (`servicePathInRepository`).
    pub folder: Option<String>,
}

/// [`resolve_by_name`], with the method and the evidence: the name a unique repository matched
/// the service by, or that it is the only one.
pub fn resolve_by_name_with_evidence(
    service_name: Option<&str>,
    repositories: &[ResolvableRepository],
) -> Option<RepositoryResolution> {
    let service = service_name.map(normalize_name).unwrap_or_default();
    if !service.is_empty() {
        let mut exact = repositories.iter().filter_map(|repository| {
            [&repository.repository_name, &repository.name]
                .into_iter()
                .filter(|candidate| !candidate.is_empty())
                .find(|candidate| normalize_name(candidate) == service)
                .map(|candidate| (repository, candidate))
        });
        if let (Some((repository, candidate)), None) = (exact.next(), exact.next()) {
            return Some(repository.resolution(
                "name-match",
                format!("Service name matches the repository name \"{candidate}\""),
            ));
        }
    }
    match repositories {
        [only] => Some(only.resolution(
            "only-repository",
            "Only repository connected to this project".to_string(),
        )),
        _ => None,
    }
}

/// `resolveWithoutStackTrace`: the one repository whose name is the service's, else the
/// only repository there is.
fn resolve_without_stack_trace(
    service_name: Option<&str>,
    repositories: &[ResolvableRepository],
) -> Option<ResolvedRepository> {
    let service = service_name.map(normalize_name).unwrap_or_default();
    if !service.is_empty() {
        let mut exact = repositories.iter().filter(|repository| {
            [&repository.repository_name, &repository.name]
                .into_iter()
                .any(|candidate| normalize_name(candidate) == service)
        });
        if let (Some(repository), None) = (exact.next(), exact.next()) {
            return Some(resolved(repository));
        }
    }
    match repositories {
        [only] => Some(resolved(only)),
        _ => None,
    }
}

fn resolved(repository: &ResolvableRepository) -> ResolvedRepository {
    ResolvedRepository {
        id: repository.id,
        organization_name: repository.organization_name.clone(),
        repository_name: repository.repository_name.clone(),
    }
}

/// `ServiceRepoLinkSuggester`'s `normalize`: lower case, letters and digits only.
fn normalize_name(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
        .collect()
}

/// What a statement failed with, as a server error.
fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("Reading AI readiness failed: {error}"))
}

/// What `POST /ai-readiness/code-fix` reads: who is asking, and the checks.
#[derive(Clone)]
struct AiReadinessApiState {
    resolver: Arc<dyn AuthResolver>,
    readiness: Arc<CodeFixReadiness>,
}

/// The resolver holds the secrets sessions are signed with: nothing of it is printed.
impl fmt::Debug for AiReadinessApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiReadinessApiState")
            .field("readiness", &self.readiness)
            .finish_non_exhaustive()
    }
}

/// `POST /ai-readiness/code-fix` (`AIReadinessAPI`), to nest under `/api`: callers told apart
/// by `resolver`, the checks read by `readiness`.
pub fn build_ai_readiness_router(
    resolver: Arc<dyn AuthResolver>,
    readiness: Arc<CodeFixReadiness>,
) -> Router {
    Router::new()
        .route("/ai-readiness/code-fix", post(project_code_fix_readiness))
        .with_state(AiReadinessApiState {
            resolver,
            readiness,
        })
}

/// The project's readiness, for a person in the project. Every check reads as OneUptime
/// itself, so this is the only gate.
async fn project_code_fix_readiness(
    State(state): State<AiReadinessApiState>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let body = body_of(&raw);
    let props = match resolve(state.resolver.as_ref(), headers, HashMap::new(), &body).await {
        Ok(props) => props,
        Err(refusal) => return refusal,
    };
    let result = async {
        let project_id = assert_person_in_project(&props)?;
        Ok(state
            .readiness
            .project_readiness(project_id)
            .await?
            .to_json())
    }
    .await;
    answer(result, &props)
}

/// `AIReadinessAPI`'s checks: someone signed in, a person, and in the project they name.
fn assert_person_in_project(props: &InteractionProps) -> Result<Uuid, DbError> {
    if props.is_anonymous() {
        return Err(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    if props.user_id.is_none() {
        return Err(DbError::NotAuthorized(NOT_A_USER_MESSAGE.to_string()));
    }
    let tenant = props
        .normalized_tenant_id()
        .ok_or_else(|| DbError::BadData(PROJECT_REQUIRED_MESSAGE.to_string()))?;
    props
        .tenant_access(&tenant)
        .and_then(|_| Uuid::parse_str(&tenant).ok())
        .ok_or_else(|| DbError::NotAuthorized(NO_ACCESS_TO_PROJECT_MESSAGE.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(name: &str, repository_name: &str) -> ResolvableRepository {
        ResolvableRepository {
            id: Uuid::new_v4(),
            name: name.to_string(),
            organization_name: "acme".to_string(),
            repository_name: repository_name.to_string(),
        }
    }

    #[test]
    fn an_exception_resolves_to_the_one_repository_named_as_its_service() {
        let api = repository("API", "checkout-api");
        let web = repository("Web", "web");
        let repositories = vec![api.clone(), web];
        let found = resolve_without_stack_trace(Some("Checkout_API"), &repositories);
        assert_eq!(found.map(|found| found.id), Some(api.id));
    }

    #[test]
    fn two_repositories_named_as_the_service_resolve_to_neither() {
        let repositories = vec![repository("checkout", "a"), repository("b", "Checkout")];
        assert_eq!(
            resolve_without_stack_trace(Some("checkout"), &repositories),
            None
        );
    }

    #[test]
    fn the_only_repository_is_the_exceptions() {
        let only = repository("x", "y");
        let found = resolve_without_stack_trace(None, std::slice::from_ref(&only));
        assert_eq!(
            found.map(|found| found.repository_name),
            Some("y".to_string())
        );
        assert_eq!(resolve_without_stack_trace(Some("svc"), &[]), None);
    }

    #[test]
    fn a_runner_blocker_names_the_runner_of_the_project() {
        let status = RunnerStatus {
            decision: Decision::Custom(Uuid::nil()),
            is_online: false,
            takes_no_code_fixes: true,
            needs_own_runner_for_its_token: false,
            kept_off_reason: None,
            runner_name: Some("build-box".to_string()),
        };
        let blocker = runner_blocker(&status).unwrap_or_default();
        assert_eq!(blocker["type"], "RunnerTakesNoCodeFixes");
        assert_eq!(blocker["runnerName"], "build-box");
        assert_eq!(
            blocker["message"],
            format!(
                "The Runner \"build-box\" this repository picks {CODE_FIXES_TURNED_OFF_ON_HOST}"
            )
        );
    }
}

#[cfg(test)]
#[path = "readiness_coverage_tests.rs"]
mod coverage_tests;
