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
//! Node resolves an exception's repository from its stack trace first, by finding the
//! trace's files in each connected repository's file tree. This server does not read a
//! repository from its Git server yet, so it resolves by the service's name and by the only
//! repository there is, and says so when that leaves the exception without one
//! ([`REPOSITORY_FILES_NOT_READ_DETAIL`]).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use chrono::Utc;
use ou_base_api::AuthResolver;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::access::connection_summaries;
use super::access::ConnectionState;
use super::gate::{CODE_FIX_AI_CREDITS_USED_UP_DETAIL, CODE_FIX_NO_LLM_PROVIDER_DETAIL};
use super::runners::{Decision, KeptOffReason, RepositoryRunnerFacts, RunnerChoice, RunnerStatus};
use super::{answer, body_of, resolve, AUTHENTICATION_REQUIRED_MESSAGE};
use crate::billing::{AiBilling, AutoRechargeState};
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

/// The same, when the exception has a stack trace Node would have looked for in each
/// repository's files, which this server does not read yet: it does not say they were not
/// found.
pub const REPOSITORY_FILES_NOT_READ_DETAIL: &str = "No connected repository could be matched to this exception — this server does not read repositories' files from their Git servers yet, so it could not look for its stack-trace files in them; no repository name matches the service, and the project has more than one repository. Connect the right repository in Code: through the GitHub App, or from GitLab, Forgejo, Gitea or any Git server.";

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
#[derive(Debug, Clone)]
struct ResolvableRepository {
    id: Uuid,
    name: String,
    organization_name: String,
    repository_name: String,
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
        }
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
    /// exception of `project_id` its reader read: a provider, the repository its
    /// `stack_trace` and its service (`primary_entity_id`) resolve to, and the Runner that
    /// repository works on.
    pub async fn exception_readiness(
        &self,
        project_id: Uuid,
        stack_trace: Option<&str>,
        primary_entity_id: Option<Uuid>,
    ) -> Result<Readiness, DbError> {
        let llm = self.llm_provider_check(project_id).await?;
        let service_name = match primary_entity_id {
            Some(service_id) => self.service_name(service_id).await?,
            None => None,
        };
        let (repository_check, repository) = match self
            .resolve_repository(project_id, stack_trace, service_name.as_deref())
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
        let agent = self.agent_check(project_id, repository.as_ref()).await?;
        Ok(Readiness {
            checks: vec![llm, repository_check, agent],
        })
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

    /// The repository check of an exception, and the Runner facts of the repository it
    /// resolved to: by its service's name, else the only repository AI can work in
    /// (`resolveRepositoryForException`, methods 2 and 3).
    async fn resolve_repository(
        &self,
        project_id: Uuid,
        stack_trace: Option<&str>,
        service_name: Option<&str>,
    ) -> Result<(ReadinessCheck, Option<RepositoryRunnerFacts>), DbError> {
        let resolvable = self.resolvable_repositories(project_id).await?;
        let resolved = resolve_without_stack_trace(service_name, &resolvable);
        let Some(resolved) = resolved else {
            let has_trace_to_look_for =
                !resolvable.is_empty() && stack_trace.is_some_and(|trace| !trace.is_empty());
            let check = ReadinessCheck::new(
                "repositoryResolved",
                false,
                "Repository resolved",
                if has_trace_to_look_for {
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
        Ok((check, facts))
    }

    /// `CodeRepositoryService.getResolvableRepositories`: every repository of the project AI
    /// can work in - one whose GitHub installation the project owns, or whose connection is
    /// the project's and was not refused - by id.
    async fn resolvable_repositories(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ResolvableRepository>, DbError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "organizationName", "repositoryName"
               FROM "CodeRepository"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "_id" ASC"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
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
        let summaries = connection_summaries(&self.db, project_id, &ids).await?;
        Ok(repositories
            .into_iter()
            .filter(|repository| {
                summaries
                    .get(&repository.id)
                    .is_some_and(|summary| summary.state == ConnectionState::Connected)
            })
            .collect())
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
