//! Whether something online can do a repository's AI work now, and if not why (Node's
//! `CodeRepositoryRunnerChoice.getStatusForRepository` and `describeRepositoryRunnerStatus`,
//! as `CodeTaskGate` asks them): the Runner the repository picks, the project's default Runner
//! it follows, or a global Runner - and an AI agent of the project's own.
//!
//! The same rule the queue's sweeper reads (`ou_workers::executors::code_fix_queue`, which this
//! crate does not depend on), in the same words: what the gate refuses here is what the queue
//! would fail the run with after waiting.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::DbError;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// How recently a Runner or an AI agent said it was alive to count as online
/// (`RunnerLiveStatus.Connected`'s five minutes).
const ALIVE_WINDOW_MINUTES: i64 = 5;

/// The release from which a global Runner that does not say takes code fixes.
const GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION: (u64, u64, u64) = (14, 0, 94);

/// What the in-cluster Runner the Kubernetes agent chart installs is named: never a
/// project's default Runner, and never one a repository's work is handed to.
const KUBERNETES_AGENT_RUNNER_NAME_PATTERN: &str = "kubernetes-agent/%";

/// `NO_GLOBAL_RUNNER_ONLINE_DETAIL`.
const NO_GLOBAL_RUNNER_ONLINE_DETAIL: &str = "No global Runner is online to work in this repository. Pick one of your Runners for it in the repository's settings in Code, or try again once the global Runner is back.";

/// `GLOBAL_RUNNERS_TAKE_NO_CODE_FIXES_DETAIL`.
const GLOBAL_RUNNERS_TAKE_NO_CODE_FIXES_DETAIL: &str = "No global Runner online takes AI code fixes, so none can work in this repository: each runs an older release or has code fixes turned off. Pick one of your Runners for it in the repository's settings in Code, or ask your OneUptime administrator to let a global Runner take them.";

/// `GLOBAL_RUNNERS_OFF_FOR_REPOSITORY_DETAIL`.
const GLOBAL_RUNNERS_OFF_FOR_REPOSITORY_DETAIL: &str = "This project does not use global Runners, and this repository picks no Runner of its own. Pick one of your Runners for it in the repository's settings in Code, or turn global Runners on under Runbooks → Runners.";

/// `GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL`.
pub(crate) const GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL: &str = "AI works in a Forgejo, Gitea or Git repository on one of your own Runners, never a global one: the repository's access token is its connection's own. Pick one of your Runners in the repository's settings in Code.";

/// `GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL`.
pub(crate) const GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL: &str = "GitLab did not let OneUptime make a short-lived token for this repository, so AI works in it on one of your own Runners. Give its connection a token of someone with the Maintainer role and the api scope (GitLab self-managed, or GitLab.com Premium or Ultimate), or pick one of your Runners in the repository's settings in Code.";

/// What a Runner whose host turned code fixes off is told to do.
const CODE_FIXES_TURNED_OFF_ON_HOST: &str = "does not take AI code fixes: ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false is set on its host. Remove that setting and restart the Runner, or pick another Runner in the repository's settings in Code.";

/// Which worker a repository's runs go to (`CodeRepositoryRunnerDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    /// The Runner the repository picks.
    Custom(Uuid),
    /// The project's default Runner, which a repository that picks none follows.
    ProjectDefault(Uuid),
    /// A global Runner: the repository picks none, and the project uses them.
    Global,
    /// Nothing: the project uses no global Runners.
    NoRunner,
}

impl Decision {
    /// Whether the work goes to a Runner of the project's own.
    pub(crate) fn is_project_runner(self) -> bool {
        matches!(self, Self::Custom(_) | Self::ProjectDefault(_))
    }
}

/// Why a global Runner may not take a repository's runs (`GlobalRunnerKeptOffReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeptOffReason {
    ConnectionToken,
    TokenNotMinted,
}

/// Whether anything online can do a repository's work now (`CodeRepositoryRunnerStatus`).
#[derive(Debug, Clone)]
pub(crate) struct RunnerStatus {
    pub(crate) decision: Decision,
    pub(crate) is_online: bool,
    pub(crate) takes_no_code_fixes: bool,
    pub(crate) kept_off_reason: Option<KeptOffReason>,
    pub(crate) runner_name: Option<String>,
}

impl RunnerStatus {
    /// Whether a global Runner may not take the repository's work for its token
    /// (`needsOwnRunnerForItsToken`).
    pub(crate) fn needs_own_runner_for_its_token(&self) -> bool {
        self.kept_off_reason.is_some()
    }

    /// Why nothing can do the repository's work now, or `None` while something can
    /// (`describeRepositoryRunnerStatus`).
    pub(crate) fn describe(&self) -> Option<String> {
        if self.is_online {
            return None;
        }
        let name = self.runner_name.as_deref();
        Some(match self.decision {
            Decision::Custom(_) if self.takes_no_code_fixes => {
                let runner = name.map_or_else(
                    || "The Runner this repository picks".to_string(),
                    |name| format!("The Runner \"{name}\" this repository picks"),
                );
                format!("{runner} {CODE_FIXES_TURNED_OFF_ON_HOST}")
            }
            Decision::Custom(_) => {
                let runner = name.map_or_else(
                    || "The Runner".to_string(),
                    |name| format!("The Runner \"{name}\""),
                );
                format!("{runner} this repository picks is not online. Check that its container is running, or pick another Runner in the repository's settings in Code.")
            }
            Decision::ProjectDefault(_) if self.takes_no_code_fixes => {
                let runner = name.map_or_else(
                    || "The project's default Runner, which this repository works on,".to_string(),
                    |name| {
                        format!("The project's default Runner, \"{name}\", which this repository works on,")
                    },
                );
                format!("{runner} {CODE_FIXES_TURNED_OFF_ON_HOST}")
            }
            Decision::ProjectDefault(_) => {
                let runner = name.map_or_else(
                    || "The project's default Runner".to_string(),
                    |name| format!("The project's default Runner, \"{name}\","),
                );
                format!("{runner} which this repository works on, is not online. Check that its container is running, or pick another Runner in the repository's settings in Code.")
            }
            Decision::Global => match self.kept_off_reason {
                Some(KeptOffReason::TokenNotMinted) => {
                    GLOBAL_RUNNER_GITLAB_TOKEN_NOT_MINTED_REFUSAL.to_string()
                }
                Some(KeptOffReason::ConnectionToken) => {
                    GLOBAL_RUNNER_REPOSITORY_TOKEN_REFUSAL.to_string()
                }
                None if self.takes_no_code_fixes => {
                    GLOBAL_RUNNERS_TAKE_NO_CODE_FIXES_DETAIL.to_string()
                }
                None => NO_GLOBAL_RUNNER_ONLINE_DETAIL.to_string(),
            },
            Decision::NoRunner => GLOBAL_RUNNERS_OFF_FOR_REPOSITORY_DETAIL.to_string(),
        })
    }
}

/// What a statement failed with, as a server error.
fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("Reading the repository's Runner failed: {error}"))
}

/// A release `value` (`v14.0.94`, `14.0.94-beta`) as numbers and whether it is a
/// prerelease, or `None` when it is no release (`VersionUtil.parse`).
pub(crate) fn parse_release(value: &str) -> Option<((u64, u64, u64), bool)> {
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

/// The Runner columns the rule reads.
const RUNNER_COLUMNS: &str = r#""name", "isGlobalRunner", "canRunCodeFixes", "takesCodeFixes", "agentVersion", "lastAlive", "hostInfo""#;

impl RunnerFacts {
    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            is_global_runner: row
                .try_get::<Option<bool>, _>("isGlobalRunner")?
                .unwrap_or(false),
            can_run_code_fixes: row
                .try_get::<Option<bool>, _>("canRunCodeFixes")?
                .unwrap_or(true),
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

/// What the rule reads: the database, and whether the server keeps repositories reached
/// with their connection's own token off global Runners (OneUptime Cloud, or
/// `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY`).
pub(crate) struct RunnerChoice<'a> {
    pub(crate) pool: &'a PgPool,
    pub(crate) project_id: Uuid,
    pub(crate) keeps_connection_tokens_off_global_runners: bool,
}

impl RunnerChoice<'_> {
    /// Whether anything online can do `repository_id`'s work now (`getStatusForRepository`),
    /// read as OneUptime: which Runner a repository picks decides where its work goes,
    /// whatever the reader may see of the setting.
    pub(crate) async fn status_for_repository(
        &self,
        repository_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<RunnerStatus, DbError> {
        let repository = sqlx::query(
            r#"SELECT "runnerId", "isGlobalRunnerPicked", "repositoryHostedAt",
                      "mintedTokenRefusedAt"
               FROM "CodeRepository"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(repository_id)
        .bind(self.project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(failed)?
        .map(|row| -> Result<RepositoryFacts, sqlx::Error> {
            Ok(RepositoryFacts {
                runner_id: row.try_get("runnerId")?,
                is_global_runner_picked: row.try_get("isGlobalRunnerPicked")?,
                repository_hosted_at: row.try_get("repositoryHostedAt")?,
                minted_token_refused_at: row.try_get("mintedTokenRefusedAt")?,
            })
        })
        .transpose()
        .map_err(failed)?
        .unwrap_or_default();
        self.status_of(&repository, now).await.map_err(failed)
    }

    async fn status_of(
        &self,
        repository: &RepositoryFacts,
        now: DateTime<Utc>,
    ) -> Result<RunnerStatus, sqlx::Error> {
        let decision = self.decide(repository).await?;
        let mut status = RunnerStatus {
            decision,
            is_online: false,
            takes_no_code_fixes: false,
            kept_off_reason: None,
            runner_name: None,
        };
        match decision {
            Decision::Custom(runner_id) | Decision::ProjectDefault(runner_id) => {
                let sql = format!(
                    r#"SELECT {RUNNER_COLUMNS} FROM "Runner"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
                );
                let runner = sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(runner_id)
                    .bind(self.project_id)
                    .fetch_optional(self.pool)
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
                    && matches!(decision, Decision::ProjectDefault(_))
                    && self.is_project_ai_agent_online(now).await?;
                status.runner_name = runner.map(|r| r.name).filter(|n| !n.is_empty());
                status.is_online = is_runner_online || is_project_agent_online;
                status.takes_no_code_fixes = takes_no_code_fixes && !is_project_agent_online;
            }
            Decision::Global | Decision::NoRunner => {
                if self.is_project_ai_agent_online(now).await? {
                    status.is_online = true;
                    return Ok(status);
                }
                if decision == Decision::Global {
                    if let Some(reason) =
                        kept_off_reason(self.keeps_connection_tokens_off_global_runners, repository)
                    {
                        status.kept_off_reason = Some(reason);
                        return Ok(status);
                    }
                    match self.global_runner_code_fix_availability(now).await? {
                        Some(true) => status.is_online = true,
                        Some(false) => status.takes_no_code_fixes = true,
                        None => {}
                    }
                }
            }
        }
        Ok(status)
    }

    /// Which worker `repository`'s runs go to (`decideForRepository`).
    async fn decide(&self, repository: &RepositoryFacts) -> Result<Decision, sqlx::Error> {
        if let Some(runner_id) = repository.runner_id {
            return Ok(Decision::Custom(runner_id));
        }
        if repository.is_global_runner_picked != Some(true) {
            let default_runner: Option<Uuid> = sqlx::query_scalar(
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
            .bind(self.project_id)
            .bind(KUBERNETES_AGENT_RUNNER_NAME_PATTERN)
            .fetch_optional(self.pool)
            .await?;
            if let Some(default_runner) = default_runner {
                return Ok(Decision::ProjectDefault(default_runner));
            }
        }
        let uses: Option<bool> = sqlx::query_scalar(
            r#"SELECT "useGlobalRunners" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .fetch_optional(self.pool)
        .await?
        .flatten();
        Ok(if uses.unwrap_or(false) {
            Decision::Global
        } else {
            Decision::NoRunner
        })
    }

    /// Whether one of the project's AI agents is online (`getOnlineProjectAIAgent`).
    async fn is_project_ai_agent_online(&self, now: DateTime<Utc>) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "AIAgent"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND ("connectionStatus" = 'connected' OR "lastAlive" > $2)
               )"#,
        )
        .bind(self.project_id)
        .bind(now - ChronoDuration::minutes(ALIVE_WINDOW_MINUTES))
        .fetch_one(self.pool)
        .await
    }

    /// Whether a global Runner that takes code fixes is online: `Some(true)`; online but
    /// none takes them: `Some(false)`; none online: `None`
    /// (`getGlobalRunnerCodeFixAvailability`).
    async fn global_runner_code_fix_availability(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Option<bool>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {RUNNER_COLUMNS} FROM "Runner"
               WHERE "isGlobalRunner" = true AND "deletedAt" IS NULL AND "lastAlive" > $1"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(now - ChronoDuration::minutes(ALIVE_WINDOW_MINUTES))
            .fetch_all(self.pool)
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(decision: Decision, takes_no_code_fixes: bool, name: Option<&str>) -> RunnerStatus {
        RunnerStatus {
            decision,
            is_online: false,
            takes_no_code_fixes,
            kept_off_reason: None,
            runner_name: name.map(str::to_string),
        }
    }

    #[test]
    fn each_runner_choice_says_why_nothing_takes_the_work() {
        let id = Uuid::nil();
        assert_eq!(
            status(Decision::Custom(id), false, Some("build-box")).describe().as_deref(),
            Some("The Runner \"build-box\" this repository picks is not online. Check that its container is running, or pick another Runner in the repository's settings in Code.")
        );
        assert_eq!(
            status(Decision::ProjectDefault(id), true, None).describe().as_deref(),
            Some("The project's default Runner, which this repository works on, does not take AI code fixes: ONEUPTIME_RUNNER_ENABLE_CODE_FIXES=false is set on its host. Remove that setting and restart the Runner, or pick another Runner in the repository's settings in Code.")
        );
        assert_eq!(
            status(Decision::Global, false, None).describe().as_deref(),
            Some(NO_GLOBAL_RUNNER_ONLINE_DETAIL)
        );
        assert_eq!(
            status(Decision::NoRunner, false, None)
                .describe()
                .as_deref(),
            Some(GLOBAL_RUNNERS_OFF_FOR_REPOSITORY_DETAIL)
        );
        let mut online = status(Decision::Global, false, None);
        online.is_online = true;
        assert_eq!(online.describe(), None);
    }

    #[test]
    fn only_repositories_reached_with_their_own_token_are_kept_off_global_runners() {
        let facts = |host: &str, refused: bool| RepositoryFacts {
            repository_hosted_at: Some(host.to_string()),
            minted_token_refused_at: refused.then(Utc::now),
            ..RepositoryFacts::default()
        };
        assert_eq!(kept_off_reason(false, &facts("Forgejo", false)), None);
        assert_eq!(
            kept_off_reason(true, &facts("Git", false)),
            Some(KeptOffReason::ConnectionToken)
        );
        assert_eq!(kept_off_reason(true, &facts("GitLab", false)), None);
        assert_eq!(
            kept_off_reason(true, &facts("GitLab", true)),
            Some(KeptOffReason::TokenNotMinted)
        );
        assert_eq!(kept_off_reason(true, &facts("GitHub", false)), None);
    }

    #[test]
    fn global_runners_take_code_fixes_from_release_14_0_94() {
        assert!(is_release_at_least(
            Some("14.0.94"),
            GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION
        ));
        assert!(is_release_at_least(
            Some("v15.0.0"),
            GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION
        ));
        assert!(!is_release_at_least(
            Some("14.0.94-beta"),
            GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION
        ));
        assert!(!is_release_at_least(
            Some("14.0.93"),
            GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION
        ));
        assert!(!is_release_at_least(
            None,
            GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION
        ));
    }
}
