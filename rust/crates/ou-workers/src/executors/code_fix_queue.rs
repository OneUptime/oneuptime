//! The queue of AI code fixes a Runner works on (Node's `CodeFixRunQueue`,
//! `CodeFixAutoRetry` and the part of `CodeRepositoryRunnerChoice` they read):
//!
//! - a queued fix that waited 30 minutes fails only when nothing online could take it,
//!   and says why - the repository's Runner is offline, global Runners are off, ... A fix
//!   that waits behind a busy Runner keeps waiting;
//! - a fix whose Runner stopped reporting is queued again only while it has attempts left
//!   and nothing shows it wrote anything (a pull request, a push, a review): one that may
//!   have pushed a branch fails instead of opening a second pull request.

use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

/// How long a queued fix waits for a Runner before the sweep asks why none took it.
pub const ORPHANED_QUEUED_TIMEOUT_MINUTES: i64 = 30;

/// How many queued fixes a sweep reads at a time.
const SWEEP_BATCH_SIZE: i64 = 100;

/// The most stale fixes one pass settles.
const STALE_BATCH_SIZE: i64 = 500;

/// A Runner or agent heard from within this many minutes is online
/// (`RUNNER_ALIVE_WINDOW_IN_MINUTES`).
const ALIVE_WINDOW_MINUTES: i64 = 5;

/// The release global Runners took AI code fixes from (`GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION`).
const GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION: (u64, u64, u64) = (14, 0, 94);

/// The names the Kubernetes agent chart registers its in-cluster Runners with, which
/// never take code fixes (`KUBERNETES_AGENT_RUNNER_NAME_PATTERN`).
const KUBERNETES_AGENT_RUNNER_NAME_PATTERN: &str = "kubernetes-agent/%";

/// The recipes the server carries out itself: never a Runner's, so never "orphaned", and tried
/// again by the job that does them when a server stops in the middle.
const SERVER_RUN_TASK_TYPES: [&str; 1] = ["GitHubPullRequestProductionReview"];

/// Attempts in all: the first, and two more by itself (`CODE_TASK_MAX_ATTEMPTS`).
const CODE_TASK_MAX_ATTEMPTS: i64 = 3;

/// Minutes waited before each attempt after the first (`CODE_TASK_RETRY_DELAYS_IN_MINUTES`).
const CODE_TASK_RETRY_DELAYS_IN_MINUTES: [i64; 2] = [1, 4];

/// What a Runner logs just before it writes to a repository or its host
/// (`CODE_FIX_WRITE_MARKERS`).
const CODE_FIX_WRITE_MARKERS: [&str; 4] = [
    "Pushing ",
    "Posting review",
    "Pull request opened",
    "Opened pull request",
];

/// The longest failure kept on the run (`AIRun.retryReason`, varchar 500).
const MAX_RETRY_REASON_LENGTH: usize = 500;

/// The longest failure a retry's note quotes.
const MAX_NOTE_REASON_LENGTH: usize = 200;

/// The longest error message a run keeps (`AIRun.errorMessage`, varchar 500).
const MAX_ERROR_MESSAGE_LENGTH: usize = 500;

/// Why a stale fix is tried again (`STALE_RUN_FAILURE`).
pub const STALE_RUN_FAILURE: &str =
    "The Runner working on it stopped reporting progress (it may have restarted).";

/// What a stale fix that is not tried again says (`STALE_RUN_ERROR_MESSAGE`).
pub const STALE_RUN_ERROR_MESSAGE: &str = "The AI agent working on this fix stopped reporting progress — its container may have crashed or been terminated. It was not tried again automatically: it may already have pushed a partial branch, or it had no attempts left. Check the agent container, then try again.";

/// No Runner or agent is online for a project's fix that names no repository.
pub const NO_RUNNER_ONLINE_FOR_PROJECT_DETAIL: &str = "No Runner is online to work in this project's repositories. Each repository works on the Runner it picks in its settings in Code; one that picks none works on the project's default Runner, or on a global Runner when the project has no default.";

/// No global Runner is online for a repository that works on one.
pub const NO_GLOBAL_RUNNER_ONLINE_DETAIL: &str = "No global Runner is online to work in this repository. Pick one of your Runners for it in the repository's settings in Code, or try again once the global Runner is back.";

/// Global Runners are online but none takes code fixes.
pub const GLOBAL_RUNNERS_TAKE_NO_CODE_FIXES_DETAIL: &str = "No global Runner online takes AI code fixes, so none can work in this repository: each runs an older release or has code fixes turned off. Pick one of your Runners for it in the repository's settings in Code, or ask your OneUptime administrator to let a global Runner take them.";

/// The project uses no global Runners and the repository picks none of its own.
pub const GLOBAL_RUNNERS_OFF_FOR_REPOSITORY_DETAIL: &str = "This project does not use global Runners, and this repository picks no Runner of its own. Pick one of your Runners for it in the repository's settings in Code, or turn global Runners on under Runbooks → Runners.";

/// A Forgejo, Gitea or Git repository is kept off global Runners (`GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL`).
pub const GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL: &str = "AI works in a Forgejo, Gitea or Git repository on one of your own Runners, never a global one: the repository's access token is its connection's own. Pick one of your Runners in the repository's settings in Code.";

/// A GitLab repository GitLab makes no short-lived token for is kept off global Runners.
pub const GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL: &str = "GitLab did not let OneUptime make a short-lived token for this repository, so AI works in it on one of your own Runners. Give its connection a token of someone with the Maintainer role and the api scope (GitLab self-managed, or GitLab.com Premium or Ultimate), or pick one of your Runners in the repository's settings in Code.";

const CODE_FIXES_TURNED_OFF_ON_HOST: &str = "does not take AI code fixes: ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false is set on its host. Remove that setting and restart the Runner, or pick another Runner in the repository's settings in Code.";

/// What a queued fix nothing could take fails with (`getOrphanedRunMessage`).
pub fn orphaned_run_message(why: &str) -> String {
    format!("No Runner picked this task up within {ORPHANED_QUEUED_TIMEOUT_MINUTES} minutes. {why}")
}

fn repository_runner_offline_detail(runner_name: Option<&str>) -> String {
    let runner = runner_name.map_or_else(
        || "The Runner".to_string(),
        |name| format!("The Runner \"{name}\""),
    );
    format!("{runner} this repository picks is not online. Check that its container is running, or pick another Runner in the repository's settings in Code.")
}

fn project_default_runner_offline_detail(runner_name: Option<&str>) -> String {
    let runner = runner_name.map_or_else(
        || "The project's default Runner".to_string(),
        |name| format!("The project's default Runner, \"{name}\","),
    );
    format!("{runner} which this repository works on, is not online. Check that its container is running, or pick another Runner in the repository's settings in Code.")
}

fn repository_runner_takes_no_code_fixes_detail(runner_name: Option<&str>) -> String {
    let runner = runner_name.map_or_else(
        || "The Runner this repository picks".to_string(),
        |name| format!("The Runner \"{name}\" this repository picks"),
    );
    format!("{runner} {CODE_FIXES_TURNED_OFF_ON_HOST}")
}

fn project_default_runner_takes_no_code_fixes_detail(runner_name: Option<&str>) -> String {
    let runner = runner_name.map_or_else(
        || "The project's default Runner, which this repository works on,".to_string(),
        |name| format!("The project's default Runner, \"{name}\", which this repository works on,"),
    );
    format!("{runner} {CODE_FIXES_TURNED_OFF_ON_HOST}")
}

/// At most `max` characters of `text`, ending with "…" when cut (`CodeFixAutoRetry.cut`).
fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// Whether a turn tried again `retries_done` times may be tried once more.
fn may_try_again(retries_done: i64) -> bool {
    retries_done.max(0).saturating_add(1) < CODE_TASK_MAX_ATTEMPTS
}

/// Minutes to wait before the next attempt, after `retries_done` retries.
fn retry_delay_in_minutes(retries_done: i64) -> i64 {
    let last = CODE_TASK_RETRY_DELAYS_IN_MINUTES.len().saturating_sub(1);
    let index = usize::try_from(retries_done.max(0))
        .unwrap_or(last)
        .min(last);
    CODE_TASK_RETRY_DELAYS_IN_MINUTES
        .get(index)
        .copied()
        .unwrap_or(1)
}

/// What the run's conversation says when an attempt is tried again (`getNote`).
fn retry_note(attempt: i64, failure: &str, delay_in_minutes: i64) -> String {
    let failure = cut(failure.trim(), MAX_NOTE_REASON_LENGTH);
    let quoted = if failure.is_empty() {
        String::new()
    } else {
        format!(": {failure}")
    };
    let stop = if failure.ends_with('.') { "" } else { "." };
    let unit = if delay_in_minutes == 1 {
        "minute"
    } else {
        "minutes"
    };
    format!(
        "Attempt {attempt} of {CODE_TASK_MAX_ATTEMPTS} failed{quoted}{stop} Trying again by itself in {delay_in_minutes} {unit}."
    )
}

/// Whether the server keeps repositories reached with their connection's own token off
/// global Runners: on OneUptime Cloud, or where `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY` is
/// set (`GlobalRunnerRepositoryTokens.keepsConnectionTokensOffGlobalRunners`).
pub fn keeps_connection_tokens_off_global_runners(deps: &ExecutorDeps) -> bool {
    deps.billing_enabled || deps.env.is_switch_on("GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY")
}

/// A release `value` (`v14.0.94`, `14.0.94-beta`) as numbers and whether it is a
/// prerelease, or `None` when it is no release (`VersionUtil.parse`).
fn parse_release(value: &str) -> Option<((u64, u64, u64), bool)> {
    let trimmed = value.trim();
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = trimmed.split('+').next().unwrap_or_default();
    let (numbers, prerelease) = match core.split_once('-') {
        Some((numbers, pre)) if !pre.is_empty() => (numbers, true),
        Some(_) => return None,
        None => (core, false),
    };
    let mut parts = numbers.split('.');
    let mut next = || -> Option<u64> {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 10 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let version = (next()?, next()?, next()?);
    if parts.next().is_some() {
        return None;
    }
    Some((version, prerelease))
}

/// Whether `release` is `since` or later; a release that cannot be read is not.
fn is_release_at_least(release: Option<&str>, since: (u64, u64, u64)) -> bool {
    match release.and_then(parse_release) {
        Some((version, prerelease)) => version > since || (version == since && !prerelease),
        None => false,
    }
}

/// A Runner row's facts that decide whether it takes AI code fixes (`RunnerCodeFixFacts`).
#[derive(Debug, Clone)]
struct RunnerFacts {
    name: String,
    is_global_runner: bool,
    can_run_code_fixes: bool,
    takes_code_fixes: Option<bool>,
    agent_version: Option<String>,
    last_alive: Option<DateTime<Utc>>,
    host_info: Option<Value>,
}

impl RunnerFacts {
    fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            name: row.try_get("name")?,
            is_global_runner: row.try_get("isGlobalRunner")?,
            can_run_code_fixes: row.try_get("canRunCodeFixes")?,
            takes_code_fixes: row.try_get("takesCodeFixes")?,
            agent_version: row.try_get("agentVersion")?,
            last_alive: row.try_get("lastAlive")?,
            host_info: row.try_get("hostInfo")?,
        })
    }

    /// Whether it takes AI code fixes (`doesRunnerTakeCodeFixes`): not when a master admin
    /// turned them off for a global Runner, nor when its host did; a global Runner that
    /// does not say takes them from release 14.0.94.
    fn takes_code_fixes(&self) -> bool {
        if self.is_global_runner && !self.can_run_code_fixes {
            return false;
        }
        if let Some(takes) = self.takes_code_fixes {
            return takes;
        }
        if !self.is_global_runner || self.last_alive.is_none() {
            return true;
        }
        is_release_at_least(
            self.agent_version.as_deref(),
            GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION,
        )
    }

    /// Whether it is the in-cluster Runner the Kubernetes agent chart registered
    /// (`RunnerService.isKubernetesAgentRunnerRow`): by its name, or the posture it reports.
    fn is_kubernetes_agent_runner(&self) -> bool {
        if self
            .name
            .trim()
            .to_lowercase()
            .starts_with("kubernetes-agent/")
        {
            return true;
        }
        let posture = self
            .host_info
            .as_ref()
            .and_then(|info| info.get("kubernetes"));
        posture.is_some_and(|posture| {
            posture.get("inCluster").and_then(Value::as_bool) == Some(true)
                && posture
                    .get("clusterIdentifier")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.trim().is_empty())
        })
    }

    fn is_connected(&self, now: DateTime<Utc>) -> bool {
        self.last_alive
            .is_some_and(|at| at > now - ChronoDuration::minutes(ALIVE_WINDOW_MINUTES))
    }
}

/// Which worker a repository's runs go to (`CodeRepositoryRunnerDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
enum RunnerDecision {
    /// The Runner the repository picks.
    Custom(Uuid),
    /// The project's default Runner, which a repository that picks none follows.
    ProjectDefault(Uuid),
    /// A global Runner: the repository picks none, and the project uses them.
    Global,
    /// Nothing: the project uses no global Runners.
    NoRunner,
}

/// Why a global Runner may not take a repository's runs (`GlobalRunnerKeptOffReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeptOffReason {
    ConnectionToken,
    TokenNotMinted,
}

/// Whether anything online can do a repository's work now (`CodeRepositoryRunnerStatus`).
#[derive(Debug, Clone)]
struct RepositoryRunnerStatus {
    decision: RunnerDecision,
    is_online: bool,
    takes_no_code_fixes: bool,
    kept_off_reason: Option<KeptOffReason>,
    runner_name: Option<String>,
}

/// A repository's facts its Runner choice reads (`CodeRepositoryRunnerFactsRow`).
#[derive(Debug, Clone, Default)]
struct RepositoryFacts {
    runner_id: Option<Uuid>,
    is_global_runner_picked: Option<bool>,
    repository_hosted_at: Option<String>,
    minted_token_refused_at: Option<DateTime<Utc>>,
}

/// Why a global Runner may not take `repository`'s runs, if it may not
/// (`getGlobalRunnerKeptOffReason`).
fn kept_off_reason(keeps_off: bool, repository: &RepositoryFacts) -> Option<KeptOffReason> {
    if !keeps_off {
        return None;
    }
    match repository.repository_hosted_at.as_deref() {
        Some("GitLab") => repository
            .minted_token_refused_at
            .map(|_| KeptOffReason::TokenNotMinted),
        Some("Forgejo" | "Git") => Some(KeptOffReason::ConnectionToken),
        // Any other value reads as GitHub (`CodeHost.readType`).
        _ => None,
    }
}

/// The project's default Runner, if it has one that can be (`findProjectDefaultRunnerId`).
async fn find_project_default_runner_id(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "Runner"
           WHERE "projectId" = $1
             AND "isProjectDefault" = true
             AND "deletedAt" IS NULL
             AND "isGlobalRunner" IS NOT TRUE
             AND "canRunRunbooks" IS NOT FALSE
             AND COALESCE(lower(btrim("name")), '') NOT LIKE $2
           ORDER BY "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(KUBERNETES_AGENT_RUNNER_NAME_PATTERN)
    .fetch_optional(pool)
    .await
}

/// Whether the project uses global Runners (`doesProjectUseGlobalRunners`).
async fn does_project_use_global_runners(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let uses: Option<bool> = sqlx::query_scalar(
        r#"SELECT "useGlobalRunners" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(uses.unwrap_or(false))
}

/// Whether one of the project's AI agents is online (`getOnlineProjectAIAgent`).
async fn is_project_ai_agent_online(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIAgent"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND ("connectionStatus" = 'connected' OR "lastAlive" > $2)
           )"#,
    )
    .bind(project_id)
    .bind(now - ChronoDuration::minutes(ALIVE_WINDOW_MINUTES))
    .fetch_one(pool)
    .await
}

/// Whether a global Runner that takes code fixes is online: `Some(true)`; online but
/// none takes them: `Some(false)`; none online: `None` (`getGlobalRunnerCodeFixAvailability`).
async fn global_runner_code_fix_availability(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Option<bool>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "name", "isGlobalRunner", "canRunCodeFixes", "takesCodeFixes",
                  "agentVersion", "lastAlive", "hostInfo"
           FROM "Runner"
           WHERE "isGlobalRunner" = true
             AND "deletedAt" IS NULL
             AND "lastAlive" > $1"#,
    )
    .bind(now - ChronoDuration::minutes(ALIVE_WINDOW_MINUTES))
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut any_takes = false;
    for row in &rows {
        let mut runner = RunnerFacts::from_row(row)?;
        runner.is_global_runner = true;
        any_takes |= runner.takes_code_fixes();
    }
    Ok(Some(any_takes))
}

/// Which worker `repository`'s runs go to (`decideForRepository`).
async fn decide_for_repository(
    pool: &PgPool,
    project_id: Uuid,
    repository: &RepositoryFacts,
) -> Result<RunnerDecision, sqlx::Error> {
    if let Some(runner_id) = repository.runner_id {
        return Ok(RunnerDecision::Custom(runner_id));
    }
    if repository.is_global_runner_picked != Some(true) {
        if let Some(default_runner) = find_project_default_runner_id(pool, project_id).await? {
            return Ok(RunnerDecision::ProjectDefault(default_runner));
        }
    }
    Ok(
        if does_project_use_global_runners(pool, project_id).await? {
            RunnerDecision::Global
        } else {
            RunnerDecision::NoRunner
        },
    )
}

/// Whether anything online can do `repository`'s work now (`getStatusForRepository`).
async fn status_for_repository(
    pool: &PgPool,
    project_id: Uuid,
    repository: &RepositoryFacts,
    keeps_off: bool,
    now: DateTime<Utc>,
) -> Result<RepositoryRunnerStatus, sqlx::Error> {
    let decision = decide_for_repository(pool, project_id, repository).await?;
    let mut status = RepositoryRunnerStatus {
        decision: decision.clone(),
        is_online: false,
        takes_no_code_fixes: false,
        kept_off_reason: None,
        runner_name: None,
    };
    match decision {
        RunnerDecision::Custom(runner_id) | RunnerDecision::ProjectDefault(runner_id) => {
            let runner = sqlx::query(
                r#"SELECT "name", "isGlobalRunner", "canRunCodeFixes", "takesCodeFixes",
                          "agentVersion", "lastAlive", "hostInfo"
                   FROM "Runner"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(runner_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?
            .map(|row| RunnerFacts::from_row(&row))
            .transpose()?;
            let is_connected = runner
                .as_ref()
                .is_some_and(|r| r.is_connected(now) && !r.is_kubernetes_agent_runner());
            let takes_no_code_fixes = is_connected
                && runner
                    .as_ref()
                    .is_some_and(|runner| !runner.takes_code_fixes());
            let is_runner_online = is_connected && !takes_no_code_fixes;
            let is_project_agent_online = !is_runner_online
                && matches!(status.decision, RunnerDecision::ProjectDefault(_))
                && is_project_ai_agent_online(pool, project_id, now).await?;
            status.runner_name = runner.map(|r| r.name).filter(|n| !n.is_empty());
            status.is_online = is_runner_online || is_project_agent_online;
            status.takes_no_code_fixes = takes_no_code_fixes && !is_project_agent_online;
        }
        RunnerDecision::Global | RunnerDecision::NoRunner => {
            if is_project_ai_agent_online(pool, project_id, now).await? {
                status.is_online = true;
                return Ok(status);
            }
            if status.decision == RunnerDecision::Global {
                if let Some(reason) = kept_off_reason(keeps_off, repository) {
                    status.kept_off_reason = Some(reason);
                    return Ok(status);
                }
                match global_runner_code_fix_availability(pool, now).await? {
                    Some(true) => status.is_online = true,
                    Some(false) => status.takes_no_code_fixes = true,
                    None => {}
                }
            }
        }
    }
    Ok(status)
}

/// Why nothing can do the repository's work now, or `None` while something can
/// (`describeRepositoryRunnerStatus`).
fn describe_repository_runner_status(status: &RepositoryRunnerStatus) -> Option<String> {
    if status.is_online {
        return None;
    }
    let name = status.runner_name.as_deref();
    Some(match status.decision {
        RunnerDecision::Custom(_) => {
            if status.takes_no_code_fixes {
                repository_runner_takes_no_code_fixes_detail(name)
            } else {
                repository_runner_offline_detail(name)
            }
        }
        RunnerDecision::ProjectDefault(_) => {
            if status.takes_no_code_fixes {
                project_default_runner_takes_no_code_fixes_detail(name)
            } else {
                project_default_runner_offline_detail(name)
            }
        }
        RunnerDecision::Global => match status.kept_off_reason {
            Some(KeptOffReason::TokenNotMinted) => {
                GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL.to_string()
            }
            Some(KeptOffReason::ConnectionToken) => {
                GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL.to_string()
            }
            None if status.takes_no_code_fixes => {
                GLOBAL_RUNNERS_TAKE_NO_CODE_FIXES_DETAIL.to_string()
            }
            None => NO_GLOBAL_RUNNER_ONLINE_DETAIL.to_string(),
        },
        RunnerDecision::NoRunner => GLOBAL_RUNNERS_OFF_FOR_REPOSITORY_DETAIL.to_string(),
    })
}

/// Whether anything online can work in the project's repositories at all
/// (`isAnyRunnerOnlineForProject`), for a fix that names no repository.
async fn is_any_runner_online_for_project(
    pool: &PgPool,
    project_id: Uuid,
    keeps_off: bool,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    if is_project_ai_agent_online(pool, project_id, now).await? {
        return Ok(true);
    }
    let picked = sqlx::query(
        r#"SELECT "runnerId", "repositoryHostedAt", "mintedTokenRefusedAt"
           FROM "CodeRepository"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT 100"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut repositories: Vec<RepositoryFacts> = Vec::with_capacity(picked.len());
    for row in &picked {
        repositories.push(RepositoryFacts {
            runner_id: row.try_get("runnerId")?,
            is_global_runner_picked: None,
            repository_hosted_at: row.try_get("repositoryHostedAt")?,
            minted_token_refused_at: row.try_get("mintedTokenRefusedAt")?,
        });
    }
    let may_use_global_runners = repositories.is_empty()
        || repositories
            .iter()
            .any(|repository| kept_off_reason(keeps_off, repository).is_none());
    if may_use_global_runners
        && does_project_use_global_runners(pool, project_id).await?
        && global_runner_code_fix_availability(pool, now).await? == Some(true)
    {
        return Ok(true);
    }
    let mut runner_ids: Vec<Uuid> = Vec::new();
    for runner_id in repositories.iter().filter_map(|r| r.runner_id) {
        if !runner_ids.contains(&runner_id) {
            runner_ids.push(runner_id);
        }
    }
    let follows_default: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "CodeRepository"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "runnerId" IS NULL
                 AND "isGlobalRunnerPicked" IS NOT TRUE
           )"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    if follows_default {
        if let Some(default_runner) = find_project_default_runner_id(pool, project_id).await? {
            if !runner_ids.contains(&default_runner) {
                runner_ids.push(default_runner);
            }
        }
    }
    for runner_id in runner_ids {
        let status = status_for_repository(
            pool,
            project_id,
            &RepositoryFacts {
                runner_id: Some(runner_id),
                is_global_runner_picked: Some(false),
                ..RepositoryFacts::default()
            },
            keeps_off,
            now,
        )
        .await?;
        if status.is_online {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Why nothing online can take a queued fix of `project_id` (in `repository_id`, if it
/// names one), or `None` while something can (`CodeFixRunQueue.getWhyNothingTakesRun`).
pub async fn why_nothing_takes_run(
    pool: &PgPool,
    project_id: Uuid,
    repository_id: Option<Uuid>,
    keeps_off: bool,
    now: DateTime<Utc>,
) -> Result<Option<String>, sqlx::Error> {
    let repository = match repository_id {
        Some(id) => sqlx::query(
            r#"SELECT "runnerId", "isGlobalRunnerPicked", "repositoryHostedAt",
                      "mintedTokenRefusedAt"
               FROM "CodeRepository"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?
        .map(|row| -> Result<RepositoryFacts, sqlx::Error> {
            Ok(RepositoryFacts {
                runner_id: row.try_get("runnerId")?,
                is_global_runner_picked: row.try_get("isGlobalRunnerPicked")?,
                repository_hosted_at: row.try_get("repositoryHostedAt")?,
                minted_token_refused_at: row.try_get("mintedTokenRefusedAt")?,
            })
        })
        .transpose()?,
        None => None,
    };
    let Some(repository) = repository else {
        return Ok(
            if is_any_runner_online_for_project(pool, project_id, keeps_off, now).await? {
                None
            } else {
                Some(NO_RUNNER_ONLINE_FOR_PROJECT_DETAIL.to_string())
            },
        );
    };
    let status = status_for_repository(pool, project_id, &repository, keeps_off, now).await?;
    Ok(describe_repository_runner_status(&status))
}

/// Fails the queued code fixes that waited past 30 minutes when nothing online could
/// take them, saying why (`CodeFixRunQueue.failOrphanedQueuedRuns`). A fix that waits
/// behind a busy Runner, or for its next attempt, keeps waiting.
pub async fn fail_orphaned_queued_runs(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let pool = &deps.pool;
    let now = Utc::now();
    let threshold = now - ChronoDuration::minutes(ORPHANED_QUEUED_TIMEOUT_MINUTES);

    // Fixes earlier Rust builds queued as 'Scheduled', a status Node never gave a code
    // fix and no Runner claims: queued, as they were meant to be.
    sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Queued', "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id" FROM "AIRun"
               WHERE "deletedAt" IS NULL
                 AND "runType" = 'CodeFix'
                 AND "status" = 'Scheduled'
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(STALE_BATCH_SIZE)
    .execute(pool)
    .await
    .map_err(failed)?;

    let server_run_task_types: Vec<String> = SERVER_RUN_TASK_TYPES
        .iter()
        .map(ToString::to_string)
        .collect();
    let keeps_off = keeps_connection_tokens_off_global_runners(deps);
    let mut why_nothing_takes: HashMap<String, Option<String>> = HashMap::new();
    let mut failed_runs: u64 = 0;
    let mut after: Option<Uuid> = None;
    while !deadline.has_passed() {
        // One that waits for its next attempt has its 30 minutes from then.
        let waiting: Vec<(Uuid, Uuid, Option<Uuid>)> = sqlx::query_as(
            r#"SELECT "_id", "projectId", "codeRepositoryId"
               FROM "AIRun"
               WHERE "deletedAt" IS NULL
                 AND "runType" = 'CodeFix'
                 AND "status" = 'Queued'
                 AND "createdAt" < $1
                 AND ("nextAttemptAt" IS NULL OR "nextAttemptAt" <= $1)
                 AND ("codeFixTaskType" IS NULL OR NOT ("codeFixTaskType" = ANY($2)))
                 AND ($3::uuid IS NULL OR "_id" > $3)
               ORDER BY "_id"
               LIMIT $4"#,
        )
        .bind(threshold)
        .bind(&server_run_task_types)
        .bind(after)
        .bind(SWEEP_BATCH_SIZE)
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let Some((last, ..)) = waiting.last() else {
            break;
        };
        after = Some(*last);
        for (run_id, project_id, repository_id) in waiting {
            let key = repository_id.map_or_else(
                || format!("project:{project_id}"),
                |id| format!("repository:{id}"),
            );
            let why = match why_nothing_takes.get(&key) {
                Some(why) => why.clone(),
                None => {
                    let why =
                        why_nothing_takes_run(pool, project_id, repository_id, keeps_off, now)
                            .await
                            .map_err(failed)?;
                    why_nothing_takes.insert(key, why.clone());
                    why
                }
            };
            let Some(why) = why else {
                continue;
            };
            let res = sqlx::query(
                r#"UPDATE "AIRun"
                   SET "status" = 'Error',
                       "completedAt" = $2,
                       "errorMessage" = $3,
                       "updatedAt" = $2
                   WHERE "_id" = $1
                     AND "status" = 'Queued'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(run_id)
            .bind(now)
            .bind(cut(&orphaned_run_message(&why), MAX_ERROR_MESSAGE_LENGTH))
            .execute(pool)
            .await
            .map_err(failed)?;
            failed_runs = failed_runs.saturating_add(res.rows_affected());
            if res.rows_affected() > 0 {
                tracing::info!(
                    run_id = %run_id,
                    project_id = %project_id,
                    "failed an orphaned queued code-fix run: nothing online can take it"
                );
            }
        }
    }
    Ok(failed_runs)
}

/// Whether the run may have written to its repository or host already
/// (`CodeFixAutoRetry.mayHaveWritten`, for a Runner that went away): a pull request it
/// recorded, a log line it writes just before pushing or reviewing, the tool that opens
/// a pull request - or a pull request of another turn of its task.
async fn may_have_written(
    pool: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
    code_task_id: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    let recorded: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIAgentTaskPullRequest"
               WHERE "aiRunId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(run_id)
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    if recorded {
        return Ok(true);
    }
    let markers: Vec<String> = CODE_FIX_WRITE_MARKERS
        .iter()
        .map(|marker| format!("%{marker}%"))
        .collect();
    let wrote: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIRunEvent"
               WHERE "aiRunId" = $1
                 AND "projectId" = $3
                 AND "deletedAt" IS NULL
                 AND (
                     ("eventType" = 'ProgressLog'
                      AND ("resultSummary"->>'message') LIKE ANY($2))
                     OR ("eventType" = 'ActionExecuted' AND "toolName" = 'open_pull_request')
                 )
           )"#,
    )
    .bind(run_id)
    .bind(&markers)
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    if wrote {
        return Ok(true);
    }
    let task_id = code_task_id.unwrap_or(run_id);
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1
               FROM "AIAgentTaskPullRequest" AS "pullRequest"
               JOIN "AIRun" AS "turn"
                 ON "turn"."_id" = "pullRequest"."aiRunId"
                AND "turn"."projectId" = "pullRequest"."projectId"
               WHERE "pullRequest"."deletedAt" IS NULL
                 AND "pullRequest"."projectId" = $2
                 AND COALESCE("turn"."codeTaskId", "turn"."_id") = $1
           )"#,
    )
    .bind(task_id)
    .bind(project_id)
    .fetch_one(pool)
    .await
}

/// Settles the code fixes whose Runner stopped reporting before `cutoff`
/// (`CodeFixRunQueue.markStaleRunAsError`): one with attempts left that cannot have
/// written anything is queued again for a later attempt, with a note in its
/// conversation; any other fails, saying it was not tried again. Those the server carries
/// out itself have no Runner and are left alone. Answers how many runs were settled.
pub async fn settle_stale_runs(
    pool: &PgPool,
    now: DateTime<Utc>,
    cutoff: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let stale = sqlx::query(
        r#"SELECT "_id", "projectId", "codeTaskId", "autoRetryCount"
           FROM "AIRun"
           WHERE "deletedAt" IS NULL
             AND "status" = 'Running'
             AND "runType" = 'CodeFix'
             AND ("codeFixTaskType" IS NULL OR "codeFixTaskType" <> ALL($3))
             AND COALESCE("lastHeartbeatAt", "startedAt", "createdAt") < $1
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(cutoff)
    .bind(STALE_BATCH_SIZE)
    .bind(&SERVER_RUN_TASK_TYPES[..])
    .fetch_all(pool)
    .await
    .map_err(failed)?;

    let mut settled: u64 = 0;
    for row in &stale {
        let run_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let code_task_id: Option<Uuid> = row.try_get("codeTaskId").map_err(failed)?;
        let retries_done = i64::from(row.try_get::<i32, _>("autoRetryCount").map_err(failed)?);

        if may_try_again(retries_done)
            && !may_have_written(pool, project_id, run_id, code_task_id)
                .await
                .map_err(failed)?
        {
            let delay = retry_delay_in_minutes(retries_done);
            let requeued = sqlx::query(
                r#"UPDATE "AIRun"
                   SET "status" = 'Queued',
                       "autoRetryCount" = $2,
                       "nextAttemptAt" = $3,
                       "retryReason" = $4,
                       "updatedAt" = $5
                   WHERE "_id" = $1
                     AND "status" = 'Running'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(run_id)
            .bind(i32::try_from(retries_done.saturating_add(1)).unwrap_or(i32::MAX))
            .bind(now + ChronoDuration::minutes(delay))
            .bind(cut(STALE_RUN_FAILURE, MAX_RETRY_REASON_LENGTH))
            .bind(now)
            .execute(pool)
            .await
            .map_err(failed)?;
            if requeued.rows_affected() > 0 {
                settled = settled.saturating_add(1);
                let note = retry_note(retries_done.saturating_add(1), STALE_RUN_FAILURE, delay);
                if let Err(err) = sqlx::query(
                    r#"INSERT INTO "AIRunEvent" (
                           "_id", "version", "projectId", "aiRunId", "sequence",
                           "eventType", "resultSummary", "createdByActorType"
                       )
                       VALUES (
                           $1, 1, $2, $3,
                           (SELECT COALESCE(MAX("sequence") + 1, 0)
                            FROM "AIRunEvent"
                            WHERE "aiRunId" = $3 AND "deletedAt" IS NULL),
                           'ProgressLog', $4, 'System'
                       )"#,
                )
                .bind(Uuid::now_v7())
                .bind(project_id)
                .bind(run_id)
                .bind(json!({ "message": note, "severity": "warning" }))
                .execute(pool)
                .await
                {
                    tracing::error!(%run_id, error = %err, "could not note the retry of a stale code-fix run");
                }
                tracing::info!(%run_id, "stale code-fix run queued again for its next attempt (nothing pushed)");
                continue;
            }
        }

        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = 'Error',
                   "completedAt" = $2,
                   "errorMessage" = $3,
                   "updatedAt" = $2
               WHERE "_id" = $1
                 AND "status" = 'Running'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(now)
        .bind(STALE_RUN_ERROR_MESSAGE)
        .execute(pool)
        .await
        .map_err(failed)?;
        settled = settled.saturating_add(res.rows_affected());
    }
    Ok(settled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retry_waits_one_minute_then_four_and_the_third_attempt_is_the_last() {
        assert!(may_try_again(0));
        assert!(may_try_again(1));
        assert!(!may_try_again(2));
        assert_eq!(retry_delay_in_minutes(0), 1);
        assert_eq!(retry_delay_in_minutes(1), 4);
        assert_eq!(retry_delay_in_minutes(7), 4);
        assert_eq!(
            retry_note(1, STALE_RUN_FAILURE, 1),
            "Attempt 1 of 3 failed: The Runner working on it stopped reporting progress (it may have restarted). Trying again by itself in 1 minute."
        );
        assert_eq!(
            retry_note(2, "boom", 4),
            "Attempt 2 of 3 failed: boom. Trying again by itself in 4 minutes."
        );
    }

    #[test]
    fn global_runners_take_code_fixes_from_release_14_0_94() {
        let runner = |takes: Option<bool>, version: Option<&str>| RunnerFacts {
            name: "global".to_string(),
            is_global_runner: true,
            can_run_code_fixes: true,
            takes_code_fixes: takes,
            agent_version: version.map(ToString::to_string),
            last_alive: Some(Utc::now()),
            host_info: None,
        };
        assert!(runner(None, Some("14.0.94")).takes_code_fixes());
        assert!(runner(None, Some("v15.1.0")).takes_code_fixes());
        assert!(!runner(None, Some("14.0.93")).takes_code_fixes());
        assert!(!runner(None, Some("14.0.94-beta.1")).takes_code_fixes());
        assert!(!runner(None, Some("not-a-version")).takes_code_fixes());
        assert!(!runner(Some(false), Some("15.0.0")).takes_code_fixes());
        assert!(runner(Some(true), Some("1.0.0")).takes_code_fixes());
        let mut turned_off = runner(Some(true), Some("15.0.0"));
        turned_off.can_run_code_fixes = false;
        assert!(!turned_off.takes_code_fixes());
        let mut project_runner = runner(None, None);
        project_runner.is_global_runner = false;
        assert!(project_runner.takes_code_fixes());
    }

    #[test]
    fn only_repositories_reached_with_their_own_token_are_kept_off_global_runners() {
        let repository = |hosted_at: &str, refused: bool| RepositoryFacts {
            repository_hosted_at: Some(hosted_at.to_string()),
            minted_token_refused_at: refused.then(Utc::now),
            ..RepositoryFacts::default()
        };
        assert_eq!(kept_off_reason(false, &repository("Forgejo", false)), None);
        assert_eq!(kept_off_reason(true, &repository("GitHub", false)), None);
        assert_eq!(kept_off_reason(true, &repository("GitLab", false)), None);
        assert_eq!(
            kept_off_reason(true, &repository("GitLab", true)),
            Some(KeptOffReason::TokenNotMinted)
        );
        assert_eq!(
            kept_off_reason(true, &repository("Forgejo", false)),
            Some(KeptOffReason::ConnectionToken)
        );
        assert_eq!(
            kept_off_reason(true, &repository("Git", false)),
            Some(KeptOffReason::ConnectionToken)
        );
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn test_deps(pool: &PgPool) -> ExecutorDeps {
        let service = ou_db_pg::PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let cache = std::sync::Arc::new(ou_cache::LocalCacheBackend::new(1_000));
        ExecutorDeps::new(pool.clone(), std::sync::Arc::new(service), cache)
    }

    async fn insert_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Code fixes', $2)"#,
        )
        .bind(project_id)
        .bind(format!("code-fixes-{project_id}"))
        .execute(pool)
        .await?;
        Ok(project_id)
    }

    async fn insert_runner(
        pool: &PgPool,
        project_id: Option<Uuid>,
        name: &str,
        last_alive_minutes_ago: Option<i64>,
    ) -> Result<Uuid, sqlx::Error> {
        let runner_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key",
                                     "isGlobalRunner", "lastAlive", "agentVersion")
               VALUES ($1, 1, $2, $3, $4, $5, $6,
                       now() - make_interval(mins => $7::int), '15.0.0')"#,
        )
        .bind(runner_id)
        .bind(project_id)
        .bind(name)
        .bind(format!("runner-{runner_id}"))
        // Each Runner's key is unique.
        .bind(format!("hashed-key-{runner_id}"))
        .bind(project_id.is_none())
        .bind(last_alive_minutes_ago.and_then(|m| i32::try_from(m).ok()))
        .execute(pool)
        .await?;
        Ok(runner_id)
    }

    async fn insert_repository(
        pool: &PgPool,
        project_id: Uuid,
        runner_id: Option<Uuid>,
    ) -> Result<Uuid, sqlx::Error> {
        let repository_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
                                             "repositoryHostedAt", "organizationName",
                                             "repositoryName", "runnerId")
               VALUES ($1, 1, $2, 'web', $3, 'GitHub', 'acme', 'web', $4)"#,
        )
        .bind(repository_id)
        .bind(project_id)
        .bind(format!("repo-{repository_id}"))
        .bind(runner_id)
        .execute(pool)
        .await?;
        Ok(repository_id)
    }

    async fn insert_fix(
        pool: &PgPool,
        project_id: Uuid,
        repository_id: Option<Uuid>,
        status: &str,
        minutes_ago: i64,
    ) -> Result<Uuid, sqlx::Error> {
        let run_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status",
                                    "codeFixTaskType", "codeRepositoryId", "createdAt",
                                    "startedAt", "lastHeartbeatAt")
               VALUES ($1, 1, $2, 'CodeFix', $3, 'FixException', $4,
                       now() - make_interval(mins => $5::int),
                       now() - make_interval(mins => $5::int),
                       now() - make_interval(mins => $5::int))"#,
        )
        .bind(run_id)
        .bind(project_id)
        .bind(status)
        .bind(repository_id)
        .bind(i32::try_from(minutes_ago).unwrap_or(i32::MAX))
        .execute(pool)
        .await?;
        Ok(run_id)
    }

    async fn status_and_error(
        pool: &PgPool,
        run_id: Uuid,
    ) -> Result<(String, Option<String>), sqlx::Error> {
        sqlx::query_as(r#"SELECT "status", "errorMessage" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run_id)
            .fetch_one(pool)
            .await
    }

    #[tokio::test]
    async fn pg_a_queued_fix_fails_only_when_nothing_online_can_take_it_and_says_why() -> TestResult
    {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let deps = test_deps(&pool);
        let project_id = insert_project(&pool).await?;
        let online = insert_runner(&pool, Some(project_id), "busy-box", Some(1)).await?;
        let offline = insert_runner(&pool, Some(project_id), "build-box", Some(60)).await?;
        let busy_repository = insert_repository(&pool, project_id, Some(online)).await?;
        let dead_repository = insert_repository(&pool, project_id, Some(offline)).await?;
        let global_repository = insert_repository(&pool, project_id, None).await?;

        // Waiting behind a busy Runner that is online: it keeps waiting, and however many do,
        // each of the others is looked at.
        let behind_busy =
            insert_fix(&pool, project_id, Some(busy_repository), "Queued", 45).await?;
        for _ in 0..SWEEP_BATCH_SIZE {
            insert_fix(&pool, project_id, Some(busy_repository), "Queued", 50).await?;
        }
        // Its repository's Runner is offline: it fails, naming the Runner.
        let orphaned = insert_fix(&pool, project_id, Some(dead_repository), "Queued", 45).await?;
        // Queued a moment ago: not yet.
        let fresh = insert_fix(&pool, project_id, Some(dead_repository), "Queued", 5).await?;
        // Waiting for its next attempt: its wait runs from that.
        let retrying = insert_fix(&pool, project_id, Some(dead_repository), "Queued", 45).await?;
        sqlx::query(
            r#"UPDATE "AIRun" SET "nextAttemptAt" = now() - interval '2 minutes' WHERE "_id" = $1"#,
        )
        .bind(retrying)
        .execute(&pool)
        .await?;
        // Picks no Runner, and no global Runner is online.
        let no_global =
            insert_fix(&pool, project_id, Some(global_repository), "Queued", 45).await?;
        // Queued by an earlier build as 'Scheduled': queued as it was meant to be.
        let scheduled =
            insert_fix(&pool, project_id, Some(busy_repository), "Scheduled", 45).await?;

        let failed_runs = fail_orphaned_queued_runs(&deps, &JobDeadline::none()).await?;
        assert_eq!(failed_runs, 2);
        assert_eq!(
            status_and_error(&pool, behind_busy).await?,
            ("Queued".to_string(), None)
        );
        assert_eq!(status_and_error(&pool, fresh).await?.0, "Queued");
        assert_eq!(status_and_error(&pool, retrying).await?.0, "Queued");
        assert_eq!(status_and_error(&pool, scheduled).await?.0, "Queued");
        assert_eq!(
            status_and_error(&pool, orphaned).await?,
            (
                "Error".to_string(),
                Some(orphaned_run_message(&repository_runner_offline_detail(
                    Some("build-box")
                )))
            )
        );
        assert_eq!(
            status_and_error(&pool, no_global).await?,
            (
                "Error".to_string(),
                Some(orphaned_run_message(NO_GLOBAL_RUNNER_ONLINE_DETAIL))
            )
        );

        // A global Runner online that takes code fixes: the next one that picks none waits.
        insert_runner(&pool, None, "global", Some(1)).await?;
        let waits = insert_fix(&pool, project_id, Some(global_repository), "Queued", 45).await?;
        assert_eq!(
            fail_orphaned_queued_runs(&deps, &JobDeadline::none()).await?,
            0
        );
        assert_eq!(status_and_error(&pool, waits).await?.0, "Queued");
        Ok(())
    }

    #[tokio::test]
    async fn pg_a_stale_fix_is_tried_again_only_when_it_cannot_have_pushed() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = insert_project(&pool).await?;
        let now = Utc::now();
        let cutoff = now - ChronoDuration::minutes(12);

        let quiet = insert_fix(&pool, project_id, None, "Running", 30).await?;
        let pushed = insert_fix(&pool, project_id, None, "Running", 30).await?;
        sqlx::query(
            r#"INSERT INTO "AIRunEvent" ("_id", "version", "projectId", "aiRunId", "sequence",
                                         "eventType", "resultSummary")
               VALUES ($1, 1, $2, $3, 0, 'ProgressLog', $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(pushed)
        .bind(json!({ "message": "Pushing oneuptime/fix-0f8fad5b to origin" }))
        .execute(&pool)
        .await?;
        let last_attempt = insert_fix(&pool, project_id, None, "Running", 30).await?;
        sqlx::query(r#"UPDATE "AIRun" SET "autoRetryCount" = 2 WHERE "_id" = $1"#)
            .bind(last_attempt)
            .execute(&pool)
            .await?;
        let alive = insert_fix(&pool, project_id, None, "Running", 1).await?;
        // The server does a production review itself: its own job does it again.
        let review = insert_fix(&pool, project_id, None, "Running", 30).await?;
        sqlx::query(r#"UPDATE "AIRun" SET "codeFixTaskType" = $2 WHERE "_id" = $1"#)
            .bind(review)
            .bind(SERVER_RUN_TASK_TYPES[0])
            .execute(&pool)
            .await?;

        assert_eq!(settle_stale_runs(&pool, now, cutoff).await?, 3);

        let (status, retries, next_attempt, reason): (
            String,
            i32,
            Option<DateTime<Utc>>,
            Option<String>,
        ) = sqlx::query_as(
            r#"SELECT "status", "autoRetryCount", "nextAttemptAt", "retryReason"
                   FROM "AIRun" WHERE "_id" = $1"#,
        )
        .bind(quiet)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status, "Queued");
        assert_eq!(retries, 1);
        assert!(next_attempt.is_some_and(|at| at > now));
        assert_eq!(reason.as_deref(), Some(STALE_RUN_FAILURE));
        let note: Option<Value> = sqlx::query_scalar(
            r#"SELECT "resultSummary" FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "eventType" = 'ProgressLog'"#,
        )
        .bind(quiet)
        .fetch_optional(&pool)
        .await?;
        assert_eq!(
            note,
            Some(json!({ "message": retry_note(1, STALE_RUN_FAILURE, 1), "severity": "warning" }))
        );

        for settled in [pushed, last_attempt] {
            assert_eq!(
                status_and_error(&pool, settled).await?,
                (
                    "Error".to_string(),
                    Some(STALE_RUN_ERROR_MESSAGE.to_string())
                )
            );
        }
        for left_alone in [alive, review] {
            assert_eq!(
                status_and_error(&pool, left_alone).await?,
                ("Running".to_string(), None)
            );
        }
        Ok(())
    }

    #[test]
    fn the_orphaned_message_names_the_wait_and_the_reason() {
        assert_eq!(
            orphaned_run_message(NO_GLOBAL_RUNNER_ONLINE_DETAIL),
            format!(
                "No Runner picked this task up within 30 minutes. {NO_GLOBAL_RUNNER_ONLINE_DETAIL}"
            )
        );
        assert_eq!(
            repository_runner_offline_detail(Some("build-box")),
            "The Runner \"build-box\" this repository picks is not online. Check that its container is running, or pick another Runner in the repository's settings in Code."
        );
        assert_eq!(cut("abcdef", 4), "abc…");
        assert!(repository_runner_offline_detail(None).contains("not online"));
        assert!(repository_runner_takes_no_code_fixes_detail(Some("box")).contains("box"));
        assert!(repository_runner_takes_no_code_fixes_detail(None).contains("code fixes"));
        assert!(project_default_runner_offline_detail(Some("def")).contains("def"));
        assert!(project_default_runner_offline_detail(None).contains("default Runner"));
        assert!(project_default_runner_takes_no_code_fixes_detail(Some("def")).contains("def"));
        assert!(project_default_runner_takes_no_code_fixes_detail(None).contains("code fixes"));

        // describe_repository_runner_status across all decision + kept_off + takes_no_code_fixes variants
        for (decision, takes_no, kept_off) in [
            (RunnerDecision::Custom(Uuid::new_v4()), true, None),
            (RunnerDecision::Custom(Uuid::new_v4()), false, None),
            (RunnerDecision::ProjectDefault(Uuid::new_v4()), true, None),
            (RunnerDecision::ProjectDefault(Uuid::new_v4()), false, None),
            (
                RunnerDecision::Global,
                false,
                Some(KeptOffReason::TokenNotMinted),
            ),
            (
                RunnerDecision::Global,
                false,
                Some(KeptOffReason::ConnectionToken),
            ),
            (RunnerDecision::Global, true, None),
            (RunnerDecision::Global, false, None),
            (RunnerDecision::NoRunner, false, None),
        ] {
            let st = RepositoryRunnerStatus {
                decision,
                is_online: false,
                takes_no_code_fixes: takes_no,
                kept_off_reason: kept_off,
                runner_name: Some("r1".to_string()),
            };
            assert!(describe_repository_runner_status(&st).is_some());
        }
        assert!(describe_repository_runner_status(&RepositoryRunnerStatus {
            decision: RunnerDecision::Global,
            is_online: true,
            takes_no_code_fixes: false,
            kept_off_reason: None,
            runner_name: None,
        })
        .is_none());
    }

    #[tokio::test]
    async fn live_why_nothing_takes_run_covers_custom_default_global_and_project_scans(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let now = Utc::now();
        let proj_id = Uuid::parse_str(
            &crate::test_helpers::seed_row(
                &pool,
                "",
                "Project",
                json!({ "name": "CodeFixScanProj" }),
            )
            .await?,
        )?;
        let pid_str = proj_id.to_string();

        // 1. No repository, no runners -> returns NO_RUNNER_ONLINE_FOR_PROJECT_DETAIL
        let none_reason = why_nothing_takes_run(&pool, proj_id, None, false, now).await?;
        assert_eq!(
            none_reason.as_deref(),
            Some(NO_RUNNER_ONLINE_FOR_PROJECT_DETAIL)
        );

        // 2. Custom runner online with takesCodeFixes = false, then true
        let custom_runner = Uuid::parse_str(
            &crate::test_helpers::seed_row(
                &pool,
                &pid_str,
                "Runner",
                json!({
                    "name": "CustomBox",
                    "key": "rk-1",
                    "isGlobalRunner": false,
                    "isProjectDefault": false,
                    "canRunRunbooks": true,
                    "canRunAiCommands": true,
                    "canRunCodeFixes": true,
                    "takesCodeFixes": false,
                    "lastAlive": now
                }),
            )
            .await?,
        )?;
        let repo_custom = Uuid::parse_str(
            &crate::test_helpers::seed_row(
                &pool,
                &pid_str,
                "CodeRepository",
                json!({
                    "name": "backend",
                    "organizationName": "acme",
                    "repositoryName": "backend",
                    "repositoryHostedAt": "GitHub",
                    "runnerId": custom_runner
                }),
            )
            .await?,
        )?;
        let r_no_fixes =
            why_nothing_takes_run(&pool, proj_id, Some(repo_custom), false, now).await?;
        assert!(r_no_fixes
            .as_deref()
            .is_some_and(|s| s.contains("CustomBox")));

        // Turn takesCodeFixes = true -> both repo-specific AND project-wide (None) become online!
        sqlx::query(r#"UPDATE "Runner" SET "takesCodeFixes" = TRUE WHERE "_id" = $1"#)
            .bind(custom_runner)
            .execute(&pool)
            .await?;
        assert!(
            why_nothing_takes_run(&pool, proj_id, Some(repo_custom), false, now)
                .await?
                .is_none()
        );
        assert!(why_nothing_takes_run(&pool, proj_id, None, false, now)
            .await?
            .is_none());

        // 3. Project default runner + repo without explicit runner
        let def_runner = Uuid::parse_str(
            &crate::test_helpers::seed_row(
                &pool,
                &pid_str,
                "Runner",
                json!({
                    "name": "DefaultBox",
                    "key": "rk-2",
                    "isGlobalRunner": false,
                    "isProjectDefault": true,
                    "canRunRunbooks": true,
                    "canRunAiCommands": true,
                    "canRunCodeFixes": true,
                    "takesCodeFixes": true,
                    "lastAlive": now
                }),
            )
            .await?,
        )?;
        let repo_def = Uuid::parse_str(
            &crate::test_helpers::seed_row(
                &pool,
                &pid_str,
                "CodeRepository",
                json!({
                    "name": "frontend",
                    "organizationName": "acme",
                    "repositoryName": "frontend",
                    "repositoryHostedAt": "GitLab",
                    "mintedTokenRefusedAt": now
                }),
            )
            .await?,
        )?;
        assert!(
            why_nothing_takes_run(&pool, proj_id, Some(repo_def), false, now)
                .await?
                .is_none()
        );
        // Offline default runner + online project AI agent -> still online via AI agent fallback!
        sqlx::query(r#"UPDATE "Runner" SET "lastAlive" = $2 WHERE "_id" IN ($1, $3)"#)
            .bind(def_runner)
            .bind(now - ChronoDuration::hours(1))
            .bind(custom_runner)
            .execute(&pool)
            .await?;
        let def_off = why_nothing_takes_run(&pool, proj_id, Some(repo_def), false, now).await?;
        assert!(def_off.as_deref().is_some_and(|s| s.contains("DefaultBox")));

        crate::test_helpers::seed_row(
            &pool,
            &pid_str,
            "AIAgent",
            json!({
                "name": "ProjAgent",
                "key": "ak-1",
                "aiAgentVersion": "1.0.0",
                "isDefault": true,
                "isGlobalAIAgent": false,
                "connectionStatus": "connected",
                "lastAlive": now
            }),
        )
        .await?;
        assert!(
            why_nothing_takes_run(&pool, proj_id, Some(repo_def), false, now)
                .await?
                .is_none()
        );
        assert!(why_nothing_takes_run(&pool, proj_id, None, false, now)
            .await?
            .is_none());

        Ok(())
    }
}
