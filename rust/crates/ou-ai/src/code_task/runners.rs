//! What does a repository's AI work, and whether it is online now (Node's
//! `CodeRepositoryRunnerChoice`, with the rules it reads: `CodeRepositoryRunner`,
//! `RunnerLiveStatus`, `RunnerCodeFixes`, `GlobalRunnerChoice` and
//! `GlobalRunnerRepositoryTokens`).
//!
//! A repository works on the Runner its settings in Code pick; one that picks none works on
//! the project's default Runner, or on a global Runner when the project has no default and
//! uses global Runners. A project's own AI agent, while online, does the work of any of them
//! but a repository that picks a Runner of its own.

use chrono::{DateTime, Duration, Utc};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::DbError;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::present::js_trim;

/// How long after its last heartbeat a Runner counts as online
/// (`RUNNER_ALIVE_WINDOW_IN_MINUTES`); an AI agent counts the same five minutes.
const ALIVE_WINDOW_MINUTES: i64 = 5;

/// The name every Runner the Kubernetes agent chart registers starts with
/// (`KUBERNETES_AGENT_RUNNER_NAME_PREFIX`, and the `/` after it).
const KUBERNETES_AGENT_NAME_PREFIX: &str = "kubernetes-agent/";

/// The release from which a global Runner takes AI code fixes
/// (`GLOBAL_RUNNER_CODE_FIXES_SINCE_VERSION`): 14.0.94.
const CODE_FIXES_SINCE: (u64, u64, u64) = (14, 0, 94);

/// An AI agent connected now (`AIAgentConnectionStatus.Connected`).
const AI_AGENT_CONNECTED: &str = "connected";

/// How many of the project's repositories are read to tell whether anything is online for
/// it (`isAnyRunnerOnlineForProject`).
const REPOSITORIES_READ_FOR_PROJECT: i64 = 100;

/// The most global Runners read (`LIMIT_MAX`).
const GLOBAL_RUNNERS_READ: i64 = 10_000;

/// What a repository's Runner setting in Code decides (`CodeRepositoryRunnerDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Decision {
    /// The Runner the repository picks.
    Custom(Uuid),
    /// The project's default Runner, which a repository that picks none works on.
    ProjectDefault(Uuid),
    /// A global Runner.
    Global,
    /// Nothing: the project uses no global Runners and has no default.
    NoRunner,
}

/// Why global Runners stay out of a repository (`GlobalRunnerKeptOffReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeptOffReason {
    /// The repository's access token is its connection's own.
    ConnectionToken,
    /// GitLab refused to make the short-lived token a fix pushes with.
    TokenNotMinted,
}

/// Whether what a repository works on is online now (`CodeRepositoryRunnerStatus`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunnerStatus {
    pub(crate) decision: Decision,
    pub(crate) is_online: bool,
    /// Online, but takes no AI code fixes.
    pub(crate) takes_no_code_fixes: bool,
    /// A global Runner would do it, but may not hold the repository's token.
    pub(crate) needs_own_runner_for_its_token: bool,
    pub(crate) kept_off_reason: Option<KeptOffReason>,
    /// The name of the Runner the repository works on, when it is one of the project's.
    pub(crate) runner_name: Option<String>,
}

impl RunnerStatus {
    fn of(decision: Decision, is_online: bool) -> Self {
        Self {
            decision,
            is_online,
            takes_no_code_fixes: false,
            needs_own_runner_for_its_token: false,
            kept_off_reason: None,
            runner_name: None,
        }
    }

    /// Whether the repository works on one of the project's own Runners.
    pub(crate) fn is_project_runner(&self) -> bool {
        matches!(
            self.decision,
            Decision::Custom(_) | Decision::ProjectDefault(_)
        )
    }
}

/// What the choice reads off a repository (`CodeRepositoryRunnerFactsRow`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RepositoryRunnerFacts {
    pub(crate) runner_id: Option<Uuid>,
    pub(crate) is_global_runner_picked: Option<bool>,
    pub(crate) repository_hosted_at: Option<String>,
    pub(crate) minted_token_refused_at: Option<DateTime<Utc>>,
}

/// How many global Runners online take AI code fixes (`GlobalRunnerCodeFixAvailability`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Availability {
    Online,
    OnlineButNoneTakesCodeFixes,
    Offline,
}

/// What the choice reads, at one moment.
pub(crate) struct RunnerChoice<'a> {
    pub(crate) pool: &'a PgPool,
    /// Whether global Runners stay out of repositories reached through a connection's own
    /// token (`keepsConnectionTokensOffGlobalRunners`).
    pub(crate) keeps_connection_tokens_off_global_runners: bool,
    pub(crate) now: DateTime<Utc>,
}

impl RunnerChoice<'_> {
    /// When a heartbeat must be later than to count as online.
    fn alive_since(&self) -> DateTime<Utc> {
        self.now - Duration::minutes(ALIVE_WINDOW_MINUTES)
    }

    /// `GlobalRunnerRepositoryTokens.getKeptOffReason`.
    pub(crate) fn kept_off_reason(&self, facts: &RepositoryRunnerFacts) -> Option<KeptOffReason> {
        if !self.keeps_connection_tokens_off_global_runners {
            return None;
        }
        match CodeRepositoryType::read(facts.repository_hosted_at.as_deref()) {
            CodeRepositoryType::GitHub => None,
            CodeRepositoryType::GitLab => facts
                .minted_token_refused_at
                .map(|_| KeptOffReason::TokenNotMinted),
            CodeRepositoryType::Forgejo | CodeRepositoryType::Git => {
                Some(KeptOffReason::ConnectionToken)
            }
        }
    }

    /// `CodeRepositoryRunnerChoice.decideForRepository`.
    pub(crate) async fn decide(
        &self,
        project_id: Uuid,
        facts: &RepositoryRunnerFacts,
    ) -> Result<Decision, DbError> {
        if let Some(runner_id) = facts.runner_id {
            return Ok(Decision::Custom(runner_id));
        }
        if facts.is_global_runner_picked != Some(true) {
            if let Some(default_id) = self.project_default_runner_id(project_id).await? {
                return Ok(Decision::ProjectDefault(default_id));
            }
        }
        if self.does_project_use_global_runners(project_id).await? {
            Ok(Decision::Global)
        } else {
            Ok(Decision::NoRunner)
        }
    }

    /// `CodeRepositoryRunnerChoice.getStatusForRepository`.
    pub(crate) async fn status_for_repository(
        &self,
        project_id: Uuid,
        facts: &RepositoryRunnerFacts,
    ) -> Result<RunnerStatus, DbError> {
        let decision = self.decide(project_id, facts).await?;
        if let Decision::Custom(runner_id) | Decision::ProjectDefault(runner_id) = decision {
            let runner = self.project_runner(project_id, runner_id).await?;
            let is_connected = runner.as_ref().is_some_and(|runner| {
                self.is_alive(runner.last_alive)
                    && !is_kubernetes_agent_runner_row(
                        runner.name.as_deref(),
                        runner.host_info.as_ref(),
                    )
            });
            // A project's own Runner is not global: only its host turns code fixes off.
            let takes_no_code_fixes = is_connected
                && runner
                    .as_ref()
                    .is_some_and(|runner| runner.takes_code_fixes == Some(false));
            let is_runner_online = is_connected && !takes_no_code_fixes;
            let is_project_agent_online = !is_runner_online
                && matches!(decision, Decision::ProjectDefault(_))
                && self.is_project_ai_agent_online(project_id).await?;
            let runner_name = runner
                .and_then(|runner| runner.name)
                .filter(|name| !name.is_empty());
            return Ok(RunnerStatus {
                is_online: is_runner_online || is_project_agent_online,
                takes_no_code_fixes: takes_no_code_fixes && !is_project_agent_online,
                runner_name,
                ..RunnerStatus::of(decision, false)
            });
        }
        if self.is_project_ai_agent_online(project_id).await? {
            return Ok(RunnerStatus::of(decision, true));
        }
        if decision != Decision::Global {
            return Ok(RunnerStatus::of(decision, false));
        }
        if let Some(reason) = self.kept_off_reason(facts) {
            return Ok(RunnerStatus {
                needs_own_runner_for_its_token: true,
                kept_off_reason: Some(reason),
                ..RunnerStatus::of(decision, false)
            });
        }
        let availability = self.global_runner_code_fix_availability().await?;
        Ok(RunnerStatus {
            takes_no_code_fixes: availability == Availability::OnlineButNoneTakesCodeFixes,
            ..RunnerStatus::of(decision, availability == Availability::Online)
        })
    }

    /// `CodeRepositoryRunnerChoice.isAnyRunnerOnlineForProject`: whether anything online
    /// could take the work of one of the project's repositories, before one is known.
    pub(crate) async fn is_any_runner_online_for_project(
        &self,
        project_id: Uuid,
    ) -> Result<bool, DbError> {
        if self.is_project_ai_agent_online(project_id).await? {
            return Ok(true);
        }
        let picked = self.picked_runners(project_id).await?;
        let may_use_global_runners = picked.is_empty()
            || picked
                .iter()
                .any(|facts| self.kept_off_reason(facts).is_none());
        if may_use_global_runners
            && self.does_project_use_global_runners(project_id).await?
            && self.global_runner_code_fix_availability().await? == Availability::Online
        {
            return Ok(true);
        }
        let mut runner_ids: Vec<Uuid> = Vec::new();
        for runner_id in picked.iter().filter_map(|facts| facts.runner_id) {
            if !runner_ids.contains(&runner_id) {
                runner_ids.push(runner_id);
            }
        }
        if self
            .has_repository_following_project_default(project_id)
            .await?
        {
            if let Some(default_id) = self.project_default_runner_id(project_id).await? {
                if !runner_ids.contains(&default_id) {
                    runner_ids.push(default_id);
                }
            }
        }
        for runner_id in runner_ids {
            let facts = RepositoryRunnerFacts {
                runner_id: Some(runner_id),
                is_global_runner_picked: Some(false),
                ..RepositoryRunnerFacts::default()
            };
            if self
                .status_for_repository(project_id, &facts)
                .await?
                .is_online
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `getRunnerLiveStatus(lastAlive) === Connected`: a heartbeat within the window.
    fn is_alive(&self, last_alive: Option<DateTime<Utc>>) -> bool {
        last_alive.is_some_and(|at| at > self.alive_since())
    }

    /// `RunnerService.findProjectDefaultRunner`: the Runner the project marks its default,
    /// while it may be one (`canBeProjectDefaultRunner`).
    async fn project_default_runner_id(&self, project_id: Uuid) -> Result<Option<Uuid>, DbError> {
        let row = sqlx::query(
            r#"SELECT "_id", "name", "isGlobalRunner", "canRunRunbooks", "hostInfo"
               FROM "Runner"
               WHERE "projectId" = $1 AND "isProjectDefault" = TRUE AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let name: Option<String> = row.try_get("name").map_err(failed)?;
        let is_global_runner: Option<bool> = row.try_get("isGlobalRunner").map_err(failed)?;
        let can_run_runbooks: Option<bool> = row.try_get("canRunRunbooks").map_err(failed)?;
        let host_info: Option<Value> = row.try_get("hostInfo").map_err(failed)?;
        let may_be_default = is_global_runner != Some(true)
            && !is_kubernetes_agent_runner_row(name.as_deref(), host_info.as_ref())
            && can_run_runbooks != Some(false);
        Ok(may_be_default.then_some(id))
    }

    /// `GlobalRunnerChoice.doesProjectUseGlobalRunners`: a project that is there, and did not
    /// turn global Runners off.
    async fn does_project_use_global_runners(&self, project_id: Uuid) -> Result<bool, DbError> {
        let row = sqlx::query(
            r#"SELECT "useGlobalRunners" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(false);
        };
        let uses: Option<bool> = row.try_get("useGlobalRunners").map_err(failed)?;
        Ok(uses != Some(false))
    }

    /// The project's Runner `runner_id`, as the status reads it.
    async fn project_runner(
        &self,
        project_id: Uuid,
        runner_id: Uuid,
    ) -> Result<Option<ProjectRunner>, DbError> {
        let row = sqlx::query(
            r#"SELECT "name", "lastAlive", "hostInfo", "takesCodeFixes"
               FROM "Runner"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(runner_id)
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(failed)?;
        row.as_ref().map(ProjectRunner::from_row).transpose()
    }

    /// `AIAgentService.getOnlineProjectAIAgent`: one of the project's AI agents that is
    /// connected, or sent a heartbeat within the window.
    async fn is_project_ai_agent_online(&self, project_id: Uuid) -> Result<bool, DbError> {
        let row = sqlx::query(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "AIAgent"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND ("connectionStatus" = $2 OR "lastAlive" > $3)
               ) AS "online""#,
        )
        .bind(project_id)
        .bind(AI_AGENT_CONNECTED)
        .bind(self.alive_since())
        .fetch_one(self.pool)
        .await
        .map_err(failed)?;
        row.try_get("online").map_err(failed)
    }

    /// `RunnerService.getGlobalRunnerCodeFixAvailability`.
    async fn global_runner_code_fix_availability(&self) -> Result<Availability, DbError> {
        let rows = sqlx::query(
            r#"SELECT "canRunCodeFixes", "takesCodeFixes", "agentVersion", "lastAlive"
               FROM "Runner"
               WHERE "isGlobalRunner" = TRUE AND "lastAlive" > $1 AND "deletedAt" IS NULL
               LIMIT $2"#,
        )
        .bind(self.alive_since())
        .bind(GLOBAL_RUNNERS_READ)
        .fetch_all(self.pool)
        .await
        .map_err(failed)?;
        if rows.is_empty() {
            return Ok(Availability::Offline);
        }
        for row in &rows {
            let can_run_code_fixes: Option<bool> =
                row.try_get("canRunCodeFixes").map_err(failed)?;
            let takes_code_fixes: Option<bool> = row.try_get("takesCodeFixes").map_err(failed)?;
            let agent_version: Option<String> = row.try_get("agentVersion").map_err(failed)?;
            let last_alive: Option<DateTime<Utc>> = row.try_get("lastAlive").map_err(failed)?;
            if does_global_runner_take_code_fixes(
                can_run_code_fixes,
                takes_code_fixes,
                agent_version.as_deref(),
                last_alive,
            ) {
                return Ok(Availability::Online);
            }
        }
        Ok(Availability::OnlineButNoneTakesCodeFixes)
    }

    /// What `isAnyRunnerOnlineForProject` reads of the project's repositories.
    async fn picked_runners(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<RepositoryRunnerFacts>, DbError> {
        let rows = sqlx::query(
            r#"SELECT "runnerId", "repositoryHostedAt", "mintedTokenRefusedAt"
               FROM "CodeRepository"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               LIMIT $2"#,
        )
        .bind(project_id)
        .bind(REPOSITORIES_READ_FOR_PROJECT)
        .fetch_all(self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|row| {
                Ok(RepositoryRunnerFacts {
                    runner_id: row.try_get("runnerId").map_err(failed)?,
                    is_global_runner_picked: None,
                    repository_hosted_at: row.try_get("repositoryHostedAt").map_err(failed)?,
                    minted_token_refused_at: row.try_get("mintedTokenRefusedAt").map_err(failed)?,
                })
            })
            .collect()
    }

    /// `CodeRepositoryRunnerChoice.hasRepositoryFollowingProjectDefault`: a repository that
    /// picks no Runner, and not a global one.
    async fn has_repository_following_project_default(
        &self,
        project_id: Uuid,
    ) -> Result<bool, DbError> {
        let row = sqlx::query(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "CodeRepository"
                   WHERE "projectId" = $1 AND "runnerId" IS NULL
                     AND ("isGlobalRunnerPicked" IS NULL OR "isGlobalRunnerPicked" = FALSE)
                     AND "deletedAt" IS NULL
               ) AS "follows""#,
        )
        .bind(project_id)
        .fetch_one(self.pool)
        .await
        .map_err(failed)?;
        row.try_get("follows").map_err(failed)
    }
}

/// A project's Runner, as the status reads it.
struct ProjectRunner {
    name: Option<String>,
    last_alive: Option<DateTime<Utc>>,
    host_info: Option<Value>,
    takes_code_fixes: Option<bool>,
}

impl ProjectRunner {
    fn from_row(row: &PgRow) -> Result<Self, DbError> {
        Ok(Self {
            name: row.try_get("name").map_err(failed)?,
            last_alive: row.try_get("lastAlive").map_err(failed)?,
            host_info: row.try_get("hostInfo").map_err(failed)?,
            takes_code_fixes: row.try_get("takesCodeFixes").map_err(failed)?,
        })
    }
}

/// `RunnerService.isKubernetesAgentRunnerRow`: the Runner the Kubernetes agent chart
/// registered, by its name or by the posture it reports (in a cluster it names). It runs
/// kubectl for its cluster only, never a repository's work.
pub(crate) fn is_kubernetes_agent_runner_row(
    name: Option<&str>,
    host_info: Option<&Value>,
) -> bool {
    let by_name = name.is_some_and(|name| {
        js_trim(name)
            .to_lowercase()
            .starts_with(KUBERNETES_AGENT_NAME_PREFIX)
    });
    let posture = host_info
        .and_then(Value::as_object)
        .and_then(|host| host.get("kubernetes"))
        .and_then(Value::as_object);
    let by_posture = posture.is_some_and(|posture| {
        posture.get("inCluster") == Some(&Value::Bool(true))
            && posture
                .get("clusterIdentifier")
                .and_then(Value::as_str)
                .is_some_and(|cluster| !js_trim(cluster).is_empty())
    });
    by_name || by_posture
}

/// `doesRunnerTakeCodeFixes` for an online global Runner: not when OneUptime turned code
/// fixes off for it, as its host says when it says, else from 14.0.94 on.
fn does_global_runner_take_code_fixes(
    can_run_code_fixes: Option<bool>,
    takes_code_fixes: Option<bool>,
    agent_version: Option<&str>,
    last_alive: Option<DateTime<Utc>>,
) -> bool {
    if can_run_code_fixes == Some(false) {
        return false;
    }
    match takes_code_fixes {
        Some(takes) => takes,
        None if last_alive.is_none() => true,
        None => is_release_taking_code_fixes(agent_version),
    }
}

/// `VersionUtil.compare(release, "14.0.94") >= 0`: a full `major.minor.patch` release (a
/// `v` before it, a build after it), never a prerelease of 14.0.94 itself; what does not
/// read as a version is older.
fn is_release_taking_code_fixes(release: Option<&str>) -> bool {
    let Some((triple, is_prerelease)) = release.and_then(parse_version) else {
        return false;
    };
    match triple.cmp(&CODE_FIXES_SINCE) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => !is_prerelease,
    }
}

/// `VersionUtil.parse`: the version's numbers, and whether it is a prerelease.
fn parse_version(raw: &str) -> Option<((u64, u64, u64), bool)> {
    let trimmed = js_trim(raw);
    let capped: String = trimmed
        .chars()
        .scan(0usize, |units, character| {
            *units += character.len_utf16();
            (*units <= 100).then_some(character)
        })
        .collect();
    let version = capped
        .strip_prefix('v')
        .or_else(|| capped.strip_prefix('V'))
        .unwrap_or(&capped);
    let (release, build) = match version.split_once('+') {
        Some((release, build)) => (release, Some(build)),
        None => (version, None),
    };
    if build.is_some_and(|build| !is_identifier_list(build)) {
        return None;
    }
    let (core, prerelease) = match release.split_once('-') {
        Some((core, prerelease)) => (core, Some(prerelease)),
        None => (release, None),
    };
    if prerelease.is_some_and(|prerelease| !is_identifier_list(prerelease)) {
        return None;
    }
    let mut numbers = core.split('.');
    let mut next = || -> Option<u64> {
        let part = numbers.next()?;
        if part.is_empty() || part.len() > 10 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let triple = (next()?, next()?, next()?);
    if numbers.next().is_some() {
        return None;
    }
    Some((triple, prerelease.is_some()))
}

/// Dot-separated identifiers of letters, digits and hyphens (`[0-9a-z-]+(\.[0-9a-z-]+)*`,
/// in any case).
fn is_identifier_list(text: &str) -> bool {
    text.split('.').all(|identifier| {
        !identifier.is_empty()
            && identifier
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// What a statement failed with, as a server error.
fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("Reading Runners failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_release_takes_code_fixes_from_14_0_94_on() {
        for (release, takes) in [
            (Some("14.0.94"), true),
            (Some("v14.0.94"), true),
            (Some(" 14.0.95 "), true),
            (Some("14.1.0-rc.1"), true),
            (Some("15.0.0+build.7"), true),
            (Some("14.0.94-rc.1"), false),
            (Some("14.0.93"), false),
            (Some("13.99.99"), false),
            (Some("14.0"), false),
            (Some("14.0.94.1"), false),
            (Some("14.0.94-"), false),
            (Some("latest"), false),
            (Some(""), false),
            (None, false),
        ] {
            assert_eq!(is_release_taking_code_fixes(release), takes, "{release:?}");
        }
    }

    #[test]
    fn a_global_runner_takes_code_fixes_as_its_host_says_unless_oneuptime_turned_them_off() {
        let alive = Some(Utc::now());
        assert!(!does_global_runner_take_code_fixes(
            Some(false),
            Some(true),
            Some("15.0.0"),
            alive
        ));
        assert!(does_global_runner_take_code_fixes(
            Some(true),
            Some(true),
            Some("1.0.0"),
            alive
        ));
        assert!(!does_global_runner_take_code_fixes(
            None,
            Some(false),
            Some("15.0.0"),
            alive
        ));
        assert!(does_global_runner_take_code_fixes(
            None,
            None,
            Some("14.0.94"),
            alive
        ));
        assert!(!does_global_runner_take_code_fixes(
            None,
            None,
            Some("14.0.93"),
            alive
        ));
        assert!(does_global_runner_take_code_fixes(None, None, None, None));
    }

    #[test]
    fn the_kubernetes_agent_runner_is_told_by_its_name_or_its_posture() {
        assert!(is_kubernetes_agent_runner_row(
            Some(" Kubernetes-Agent/prod "),
            None
        ));
        assert!(!is_kubernetes_agent_runner_row(
            Some("kubernetes-agent"),
            None
        ));
        assert!(!is_kubernetes_agent_runner_row(Some("my-runner"), None));
        let in_cluster = json!({"kubernetes": {"inCluster": true, "clusterIdentifier": "prod"}});
        assert!(is_kubernetes_agent_runner_row(
            Some("my-runner"),
            Some(&in_cluster)
        ));
        let blank = json!({"kubernetes": {"inCluster": true, "clusterIdentifier": "  "}});
        assert!(!is_kubernetes_agent_runner_row(None, Some(&blank)));
        let outside = json!({"kubernetes": {"inCluster": false, "clusterIdentifier": "prod"}});
        assert!(!is_kubernetes_agent_runner_row(None, Some(&outside)));
        let older_markers = json!({"agentPosture": {}, "kind": "kubernetes-agent"});
        assert!(!is_kubernetes_agent_runner_row(
            Some("oneuptime-k8s-ai-agent:x"),
            Some(&older_markers)
        ));
    }
}
