//! `AIAgent:UpdateConnectionStatus`: an AI agent's `connectionStatus` follows its heartbeat, and
//! its owners are told when it changes, as Node's `Workers/Jobs/AIAgent/UpdateConnectionStatus.ts`
//! and `AIAgentService.notifyOwnersOnStatusChange` did. Every minute:
//!
//! 1. The agents whose stored status disagrees with their heartbeat are read, a page at a time:
//!    silent for [`AI_AGENT_STALE_AFTER_MINUTES`] of the time OneUptime was receiving - or never
//!    heard from - and not marked `disconnected`; then those heard from since, and not marked
//!    `connected`. A heartbeat writes only `lastAlive`: here is where an agent is marked connected
//!    again.
//! 2. Each is written its new status only while it still stands as it was read: a heartbeat that
//!    landed in between keeps it connected, and of two runs at once only one writes it.
//! 3. A project agent whose status changed from one to the other - never from none - has its
//!    owners told: its owner users and the members of its owner teams, or the project's owners
//!    when it has none, each on every channel their "AI agent status changed" setting has on. A
//!    global agent's owners are not told on a server that bills (OneUptime Cloud). What they are
//!    owed is written down with the status, and has a job of its own ([`crate::owed_notices`]):
//!    whoever could not be told is told later, as long as it is still so, and nobody twice.
//!
//! Time OneUptime itself was down does not count as an agent's silence: an agent cannot check in
//! while OneUptime restarts or upgrades (`ReceivingCoverage`, issue #2825). An agent whose status
//! could not be written fails the run, once the others are written (#13052).

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::owed_notices::{change_owing, OwedNotice};
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_notifications::whatsapp_templates::WhatsAppTemplateId;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::catalog::{DomainExecutorRegistry, JobDomain};
use crate::cron::HandlerError;
use crate::execution::JobDeadline;
use crate::executors::owner_notifications::{build_whatsapp_payload, resolve_resource_owners};
use crate::executors::support::{failed, ExecutorDeps};
use crate::node_dates::{dates_in_timezones, prefers_twelve_hour};
use crate::owed_notices::{self, Notice, Telling};
use crate::owner_words::{PUSH_REQUIRE_INTERACTION_VAR, PUSH_TAG_VAR};
use crate::receiving_coverage::{ComesBack, ReceivingCoverage};
use crate::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationService,
};

/// The job's name.
pub const AI_AGENT_CONNECTION_STATUS_JOB_NAME: &str = "AIAgent:UpdateConnectionStatus";

/// The job that tells an agent's owners what they are owed.
pub const AI_AGENT_STATUS_NOTICE_JOB_NAME: &str = "AIAgent:TellOwnersOfConnectionStatus";

/// An agent silent for this long of the time OneUptime was receiving is disconnected (Node's
/// `STALE_CUTOFF_IN_MINUTES`: its old check, `difference in minutes > 2`, flipped once an agent
/// was three whole minutes stale).
pub const AI_AGENT_STALE_AFTER_MINUTES: i64 = 3;

/// The notification setting an AI agent's owners turn these notices on and off with
/// (`NotificationSettingEventType.SEND_AI_AGENT_STATUS_CHANGED_OWNER_NOTIFICATION`). It is not one
/// a person gets by default, as in Node.
pub const EVENT_AI_AGENT_STATUS_CHANGED_OWNER: &str =
    "Send AI agent status changed notification when I am the owner of the AI agent";

/// How many agents a page reads.
const PAGE_SIZE: i64 = 500;

/// An AI agent's connection status (`AIAgentConnectionStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AiAgentConnectionStatus {
    /// It checks in.
    Connected,
    /// It stopped checking in.
    Disconnected,
}

impl AiAgentConnectionStatus {
    /// As it is stored.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::Disconnected => "disconnected",
        }
    }

    /// As its owners read it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::Disconnected => "Disconnected",
        }
    }
}

/// Whether moving an agent from `stored` to `new` is a change its owners are told of (Node's
/// `onBeforeUpdate`): only from a status it had, to another. An agent that never had one is not
/// told of.
pub fn is_told(stored: Option<&str>, new: AiAgentConnectionStatus) -> bool {
    stored.is_some_and(|stored| !stored.is_empty() && stored != new.as_str())
}

/// What an AI agent's owners are told of a change: the title, the email's subject, and the
/// sentence its text message and call say.
pub fn notice_words(status: AiAgentConnectionStatus, agent_name: &str) -> (String, String, String) {
    let label = status.label();
    (
        format!("{agent_name} is {label}"),
        format!("[AI Agent {label}] {agent_name}"),
        format!("AI Agent {agent_name} is {label}."),
    )
}

/// What one run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiAgentStatusRun {
    /// Agents written `disconnected`.
    pub disconnected: u64,
    /// Agents written `connected`.
    pub connected: u64,
    /// Agents whose status could not be written.
    pub failed: u64,
}

impl AiAgentStatusRun {
    /// How many agents this run moved.
    pub fn moved(&self) -> u64 {
        self.disconnected.saturating_add(self.connected)
    }
}

/// The agents, each with what an [`AgentRow`] is read from.
const AGENTS: &str = r#"SELECT a."_id", a."name", a."description", a."projectId", p."name" AS "projectName",
                  COALESCE(a."isGlobalAIAgent", FALSE) AS "isGlobalAIAgent",
                  a."lastAlive", a."connectionStatus"
           FROM "AIAgent" a
           LEFT JOIN "Project" p ON p."_id" = a."projectId"
           WHERE a."deletedAt" IS NULL"#;

/// An agent as a pass reads it: where it stands, and what its notice names.
#[derive(Debug, Clone)]
struct AgentRow {
    id: Uuid,
    name: Option<String>,
    description: Option<String>,
    project_id: Option<Uuid>,
    project_name: Option<String>,
    is_global: bool,
    last_alive: Option<DateTime<Utc>>,
    connection_status: Option<String>,
}

impl AgentRow {
    fn of(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            project_id: row.try_get("projectId")?,
            project_name: row.try_get("projectName")?,
            is_global: row.try_get("isGlobalAIAgent")?,
            last_alive: row.try_get("lastAlive")?,
            connection_status: row.try_get("connectionStatus")?,
        })
    }
}

/// What a pass reads, and the moment `$2` is: the agents it would write `status`.
fn pass_condition(status: AiAgentConnectionStatus) -> &'static str {
    match status {
        AiAgentConnectionStatus::Disconnected => {
            r#"(a."lastAlive" IS NULL OR a."lastAlive" <= $2)
               AND (a."connectionStatus" IS NULL OR a."connectionStatus" <> 'disconnected')"#
        }
        AiAgentConnectionStatus::Connected => {
            r#"a."lastAlive" > $2
               AND (a."connectionStatus" IS NULL OR a."connectionStatus" <> 'connected')"#
        }
    }
}

/// A page of the agents the pass for `status` reads, after `after` by id.
async fn read_page(
    pool: &PgPool,
    status: AiAgentConnectionStatus,
    after: Option<Uuid>,
    silent_before: DateTime<Utc>,
) -> Result<Vec<AgentRow>, sqlx::Error> {
    let sql = format!(
        r#"{AGENTS}
             AND ($1::uuid IS NULL OR a."_id" > $1)
             AND {}
           ORDER BY a."_id" ASC
           LIMIT {PAGE_SIZE}"#,
        pass_condition(status),
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(after)
        .bind(silent_before)
        .fetch_all(pool)
        .await?;
    rows.iter().map(AgentRow::of).collect()
}

/// The agent `id`, unless it is gone.
async fn read_agent(pool: &PgPool, id: Uuid) -> Result<Option<AgentRow>, sqlx::Error> {
    let sql = format!(r#"{AGENTS} AND a."_id" = $1"#);
    let row = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id);
    let row = row.fetch_optional(pool).await?;
    row.as_ref().map(AgentRow::of).transpose()
}

/// Writes `status` on the agent, only while it stands as the pass read it: the status read, and
/// a heartbeat on the same side of `silent_before`. Its owners are owed the change that it is at
/// `now`. Whether it was written.
async fn write_status(
    pool: &PgPool,
    agent: &AgentRow,
    status: AiAgentConnectionStatus,
    silent_before: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let heartbeat = match status {
        AiAgentConnectionStatus::Disconnected => r#"("lastAlive" IS NULL OR "lastAlive" <= $4)"#,
        AiAgentConnectionStatus::Connected => r#""lastAlive" > $4"#,
    };
    let sql = format!(
        r#"UPDATE "AIAgent"
           SET "connectionStatus" = $2, "version" = "version" + 1, "updatedAt" = now()
           WHERE "_id" = $1 AND "deletedAt" IS NULL
             AND "connectionStatus" IS NOT DISTINCT FROM $3
             AND {heartbeat}"#
    );
    let change = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(agent.id)
        .bind(status.as_str())
        .bind(agent.connection_status.as_deref())
        .bind(silent_before);
    let owed = AiAgentStatusNotice::owed_for(agent, status, now);
    change_owing(pool, change, owed.as_ref()).await
}

/// What an agent's owners are owed: that it is now `status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AiAgentStatusNotice {
    ai_agent_id: Uuid,
    status: AiAgentConnectionStatus,
}

impl AiAgentStatusNotice {
    /// What is owed for `agent`, which is written `status` at `now`: nothing for its first status.
    /// While one of an agent waits, another of the same status is not written.
    fn owed_for(
        agent: &AgentRow,
        status: AiAgentConnectionStatus,
        now: DateTime<Utc>,
    ) -> Option<OwedNotice> {
        if !is_told(agent.connection_status.as_deref(), status) {
            return None;
        }
        let key = format!("ai-agent-{}:{}", status.as_str(), agent.id);
        let notice = Self {
            ai_agent_id: agent.id,
            status,
        };
        let owed = notice.owed(format!("{key}:{}", now.timestamp_millis()));
        Some(owed.unless_owed(key))
    }
}

#[async_trait]
impl Notice for AiAgentStatusNotice {
    const JOB: &'static str = AI_AGENT_STATUS_NOTICE_JOB_NAME;
    const DOMAIN: JobDomain = JobDomain::Ai;

    /// Tells a project agent's owners - or the project's, when it has none - each on every channel
    /// their "AI agent status changed" setting has on, while the agent still has the status.
    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let agent = read_agent(&deps.pool, self.ai_agent_id).await;
        let is_so =
            |agent: &AgentRow| agent.connection_status.as_deref() == Some(self.status.as_str());
        let Some(agent) = agent.map_err(failed)?.filter(is_so) else {
            return Ok(());
        };
        let requests = requests_to_owners(deps, &agent, self.status).await;
        let service = UserNotificationService::from_executor_deps(deps);
        telling
            .tell_people(&service, requests.map_err(failed)?, false)
            .await;
        Ok(())
    }
}

/// Registers the job that tells the owners.
pub fn register_notice(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    owed_notices::register_notice::<AiAgentStatusNotice>(registry, deps);
}

/// What each owner of `agent`, or of its project when it has none, is told now that it is
/// `status`.
async fn requests_to_owners(
    deps: &ExecutorDeps,
    agent: &AgentRow,
    status: AiAgentConnectionStatus,
) -> Result<Vec<SendUserNotificationRequest>, sqlx::Error> {
    // A global agent of no project has nobody to tell; on OneUptime Cloud, a global agent's
    // project is not told either.
    let project_id = (agent.project_id).filter(|_| !(agent.is_global && deps.billing_enabled));
    let Some(project_id) = project_id else {
        return Ok(Vec::new());
    };
    let (owners, is_project_owners) = resolve_resource_owners(
        &deps.pool,
        project_id,
        "AIAgentOwnerUser",
        "AIAgentOwnerTeam",
        "aiAgentId",
        agent.id,
        true,
    )
    .await?;
    // Each owner's time zone and clock, which the notice's "last heard from" is written in.
    let clocks: HashMap<Uuid, (Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "timezone", "clockFormat" FROM "User" WHERE "_id" = ANY($1)"#,
    )
    .bind(&owners)
    .fetch_all(&deps.pool)
    .await?
    .into_iter()
    .map(|(id, timezone, clock): (Uuid, Option<String>, Option<String>)| (id, (timezone, clock)))
    .collect();

    let named = |name: &Option<String>, otherwise: &str| {
        let name = name.clone().filter(|name| !name.trim().is_empty());
        name.unwrap_or_else(|| otherwise.to_string())
    };
    let agent_name = named(&agent.name, "AI Agent");
    let description = named(&agent.description, "No description provided");
    let project_name = named(&agent.project_name, "Project");
    // The project's Code page, where a repository's request box says whether an agent is online.
    let link = format!("{}/dashboard/{project_id}/code", deps.public_base_url());
    let label = status.label();
    let (title, subject, sentence) = notice_words(status, &agent_name);
    let last_alive = agent.last_alive.unwrap_or_else(Utc::now);
    let request_to = |user_id: Uuid| {
        let (timezone, clock_format) = clocks.get(&user_id).cloned().unwrap_or_default();
        let last_heard_from = dates_in_timezones(
            last_alive,
            &timezone.as_deref().into_iter().collect::<Vec<_>>(),
            prefers_twelve_hour(clock_format.as_deref()),
        )
        .join("<br/>");
        let mut vars = Map::new();
        let mut set = |key: &str, value: String| {
            vars.insert(key.to_string(), Value::String(value));
        };
        set("title", title.clone());
        set("aiAgentName", agent_name.clone());
        set("aiAgentDescription", description.clone());
        set("projectName", project_name.clone());
        set("aiAgentStatus", label.to_string());
        set("lastAlive", last_heard_from);
        set("viewAIAgentsLink", link.clone());
        if !is_project_owners {
            set("isOwner", "true".to_string());
        }
        vars.insert(PUSH_REQUIRE_INTERACTION_VAR.to_string(), Value::Bool(true));
        // Every agent of the project has the same page.
        let tag = format!("ai-agent-status-changed-{}", agent.id);
        vars.insert(PUSH_TAG_VAR.to_string(), Value::String(tag));
        SendUserNotificationRequest {
            project_id,
            user_id,
            event_type: EVENT_AI_AGENT_STATUS_CHANGED_OWNER.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: subject.clone(),
                is_subject_literal: true,
                template_type: Some("AIAgentConnectionStatusChange.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: build_notification_sms(&sentence),
            call_message: format!(
                "This is a message from OneUptime. {sentence} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye."
            ),
            push_title: format!("AI Agent {label}: {agent_name}"),
            push_body: format!(
                "AI Agent {agent_name} is {label} in {project_name}. Click to view details."
            ),
            push_url: Some(link.clone()),
            whatsapp: Some(build_whatsapp_payload(
                WhatsAppTemplateId::AIAgentStatusChangedOwnerNotification,
                &[
                    ("ai_agent_name", agent_name.clone()),
                    ("ai_agent_status", label.to_string()),
                    ("ai_agent_link", link.clone()),
                ],
            )),
            telegram_html: None,
            workspace_markdown: None,
            about: NotificationAbout {
                project_id: Some(project_id),
                user_id: Some(user_id),
                ..NotificationAbout::default()
            },
        }
    };
    Ok(owners.into_iter().map(request_to).collect())
}

/// Every agent the pass for `status` reads, a page at a time, each written with what its owners are
/// owed, until the deadline.
async fn walk_pass(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    status: AiAgentConnectionStatus,
    silent_before: DateTime<Utc>,
    now: DateTime<Utc>,
    run: &mut AiAgentStatusRun,
) -> Result<(), HandlerError> {
    let page_size = usize::try_from(PAGE_SIZE).unwrap_or(500);
    let mut after = None;
    loop {
        if deadline.has_passed() {
            return Ok(());
        }
        let page = read_page(&deps.pool, status, after, silent_before)
            .await
            .map_err(failed)?;
        let Some(last) = page.last() else {
            return Ok(());
        };
        after = Some(last.id);
        for agent in &page {
            if deadline.has_passed() {
                return Ok(());
            }
            match write_status(&deps.pool, agent, status, silent_before, now).await {
                Ok(false) => {}
                Ok(true) => match status {
                    AiAgentConnectionStatus::Disconnected => run.disconnected += 1,
                    AiAgentConnectionStatus::Connected => run.connected += 1,
                },
                Err(error) => {
                    run.failed += 1;
                    tracing::error!(
                        ai_agent_id = %agent.id,
                        error = %error,
                        "{AI_AGENT_CONNECTION_STATUS_JOB_NAME}: could not mark AI agent {} {}; the next run tries again.",
                        agent.id,
                        status.as_str(),
                    );
                }
            }
        }
        if page.len() < page_size {
            return Ok(());
        }
    }
}

/// One run at `now`: the agents gone silent, then the agents heard from again. Of an agent with
/// no status whose heartbeat lands between the two, the second - the fresher - says it is
/// connected.
pub async fn update_ai_agent_connection_status_at(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<AiAgentStatusRun, HandlerError> {
    // Three minutes of the time OneUptime was receiving: with no gap, three minutes ago. While
    // that cannot be read no agent is called disconnected: the next run looks again (#17766).
    let coverage = ReceivingCoverage::new(deps.pool.clone());
    let silent_before = coverage
        .get_heartbeat_cutoff(AI_AGENT_STALE_AFTER_MINUTES, now, ComesBack::SOON)
        .await
        .map_err(failed)?;
    let mut run = AiAgentStatusRun::default();
    for status in [
        AiAgentConnectionStatus::Disconnected,
        AiAgentConnectionStatus::Connected,
    ] {
        walk_pass(deps, deadline, status, silent_before, now, &mut run).await?;
    }
    Ok(run)
}

/// One run now. An agent left with the wrong status fails it, after the others are written.
pub async fn update_ai_agent_connection_status(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<AiAgentStatusRun, HandlerError> {
    let run = update_ai_agent_connection_status_at(deps, deadline, Utc::now()).await?;
    if run.failed > 0 {
        return Err(HandlerError::Failed(format!(
            "{AI_AGENT_CONNECTION_STATUS_JOB_NAME}: {} AI agent(s) could not be marked with their status; the next run tries again.",
            run.failed
        )));
    }
    if run.moved() > 0 {
        tracing::debug!(
            "{AI_AGENT_CONNECTION_STATUS_JOB_NAME}: {} marked Disconnected, {} marked Connected.",
            run.disconnected,
            run.connected,
        );
    }
    Ok(run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{capture_mail_service, seed_row};
    use chrono::Duration as ChronoDuration;
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn only_a_change_from_a_status_it_had_is_told() {
        use AiAgentConnectionStatus::{Connected, Disconnected};
        assert!(is_told(Some("connected"), Disconnected));
        assert!(is_told(Some("disconnected"), Connected));
        assert!(!is_told(None, Connected));
        assert!(!is_told(None, Disconnected));
        assert!(!is_told(Some(""), Disconnected));
        assert!(!is_told(Some("connected"), Connected));
    }

    #[test]
    fn the_notice_says_what_node_said() {
        assert_eq!(
            notice_words(AiAgentConnectionStatus::Disconnected, "Build agent"),
            (
                "Build agent is Disconnected".to_string(),
                "[AI Agent Disconnected] Build agent".to_string(),
                "AI Agent Build agent is Disconnected.".to_string(),
            )
        );
        assert_eq!(
            notice_words(AiAgentConnectionStatus::Connected, "Build agent").1,
            "[AI Agent Connected] Build agent"
        );
    }

    #[tokio::test]
    async fn live_pg_ai_agent_connection_status_flips_and_notifies_owners(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (mail_svc, _sent) = capture_mail_service(&pool, false);
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let deps = ExecutorDeps::new(
            pool.clone(),
            pg_service,
            Arc::new(LocalCacheBackend::new(64)) as Arc<dyn CacheBackend>,
        )
        .with_mail_service(mail_svc);

        let pid = Uuid::new_v4();
        let pid_str = pid.to_string();
        seed_row(
            &pool,
            &pid_str,
            "Project",
            json!({ "_id": pid, "name": "AIP", "slug": "aip" }),
        )
        .await?;
        let owner_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "User",
            json!({ "_id": owner_id, "email": "aiown@example.com", "name": "AI Owner" }),
        )
        .await?;
        let team_id = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "Team",
            json!({ "_id": team_id, "name": "AITeam", "slug": "aiteam" }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "TeamMember",
            json!({ "teamId": team_id, "userId": owner_id, "hasAcceptedInvitation": true }),
        )
        .await?;

        let now = Utc::now();
        let silent_agent = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "AIAgent",
            json!({
                "_id": silent_agent,
                "name": "SilentBot",
                "description": "Goes quiet",
                "key": "ak-1",
                "aiAgentVersion": "1.0.0",
                "connectionStatus": "connected",
                "lastAlive": (now - ChronoDuration::minutes(15)).to_rfc3339()
            }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "AIAgentOwnerUser",
            json!({ "aiAgentId": silent_agent, "userId": owner_id }),
        )
        .await?;
        seed_row(
            &pool,
            &pid_str,
            "AIAgentOwnerTeam",
            json!({ "aiAgentId": silent_agent, "teamId": team_id }),
        )
        .await?;

        let fresh_agent = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "AIAgent",
            json!({
                "_id": fresh_agent,
                "name": "FreshBot",
                "key": "ak-2",
                "aiAgentVersion": "1.0.0",
                "connectionStatus": "disconnected",
                "lastAlive": (now - ChronoDuration::seconds(10)).to_rfc3339()
            }),
        )
        .await?;

        let run = update_ai_agent_connection_status(&deps, &JobDeadline::none()).await?;
        assert_eq!(run.disconnected, 1);
        assert_eq!(run.connected, 1);
        assert_eq!(run.failed, 0);

        // Each of the two owes its owners the change.
        let owed = || async {
            let owed = r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "payload" ->> 'jobName' = $1"#;
            let owed = sqlx::query_scalar::<_, i64>(owed);
            let owed = owed.bind(AI_AGENT_STATUS_NOTICE_JOB_NAME);
            owed.fetch_one(&pool).await
        };
        assert_eq!(owed().await?, 2);

        // Agent with NULL previous connectionStatus flips silently without emailing owners; expired deadline is a no-op!
        let init_agent = Uuid::new_v4();
        seed_row(
            &pool,
            &pid_str,
            "AIAgent",
            json!({
                "_id": init_agent,
                "name": "InitBot",
                "key": "ak-3",
                "aiAgentVersion": "1.0.0",
                "lastAlive": (now - ChronoDuration::minutes(20)).to_rfc3339()
            }),
        )
        .await?;
        let expired = JobDeadline::none();
        expired.end(crate::execution::DeadlineReason::Timeout("expired".into()));
        let exp_run = update_ai_agent_connection_status(&deps, &expired).await?;
        assert_eq!(exp_run.moved(), 0);
        let init_run = update_ai_agent_connection_status(&deps, &JobDeadline::none()).await?;
        assert_eq!(init_run.disconnected, 1);
        assert_eq!(owed().await?, 2);
        Ok(())
    }
}
