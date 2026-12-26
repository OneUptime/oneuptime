//! A project with an open incident and alert, the fixes made for them, and the chat channels
//! that hear of them.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_ai::auto_remediation::resource_type::AiResourceType;
use ou_ai::auto_remediation::RemediationServices;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
};
use ou_db_pg::{PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor};
use ou_jobs::PgJobQueue;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::DashboardUrl;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The incident's and alert's channels, and what was posted or refreshed in them.
#[derive(Debug, Default)]
pub struct Channels {
    posted: Mutex<Vec<WorkspaceMessage>>,
    refreshed: Mutex<Vec<(String, String, Vec<WorkspaceMessageBlocks>)>>,
}

impl Channels {
    /// Everything posted so far, the first first.
    pub fn posted(&self) -> Vec<WorkspaceMessage> {
        self.posted.lock().clone()
    }

    /// Every `refresh_kept_message_blocks` call recorded so far: `(project_id, message_key, blocks)`.
    pub fn refreshed(&self) -> Vec<(String, String, Vec<WorkspaceMessageBlocks>)> {
        self.refreshed.lock().clone()
    }
}

#[async_trait]
impl WorkspaceMessaging for Channels {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.posted.lock().push(message.clone());
        Vec::new()
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}

    async fn refresh_kept_message_blocks(
        &self,
        project_id: &str,
        message_key: &str,
        blocks: &[WorkspaceMessageBlocks],
    ) {
        self.refreshed.lock().push((
            project_id.to_owned(),
            message_key.to_owned(),
            blocks.to_vec(),
        ));
    }
}

/// One entry of an incident's or alert's feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub event_type: String,
    pub markdown: String,
    pub color: String,
}

/// A project with an open incident and an open alert, on a database of the test's own.
pub struct World {
    // Dropped with the test, and its database with it.
    _database: TestPgDatabase,
    pub pool: PgPool,
    pub channels: Arc<Channels>,
    /// What the audit log is told through the services.
    pub audit: Arc<RecordingAuditEmitter>,
    pub services: RemediationServices,
    pub project_id: Uuid,
    pub incident_id: Uuid,
    pub alert_id: Uuid,
}

impl World {
    /// The world, or none where the test has no PostgreSQL.
    pub async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        // The reads OneUptime AI shares with the MCP server, as the server's app installs them.
        ou_ai::shared_tool_reads::install_shared_tool_reader(Arc::new(
            ou_mcp::SharedToolReads::default(),
        ));
        // The job queue, as the server makes it when it starts.
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let project_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug, "enableAi",
                   "enableAutomaticIncidentRemediation", "enableAutomaticAlertRemediation")
               VALUES (1, 'Shop', $1, TRUE, TRUE, TRUE) RETURNING "_id""#,
        )
        .bind(format!("shop-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        let state = |table: &'static str, name: &'static str, is_resolved: bool, order: i32| {
            let pool = pool.clone();
            // An alert's states have no slug of their own.
            let (slug, slug_value) = if table == "IncidentState" {
                (", slug", ", lower($2)")
            } else {
                ("", "")
            };
            async move {
                sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
                    r##"INSERT INTO "{table}" (version, "projectId", name, color, "order",
                           "isCreatedState", "isResolvedState"{slug})
                        VALUES (1, $1, $2, '#ef4444', $3, NOT $4, $4{slug_value})
                        RETURNING "_id""##
                )))
                .bind(project_id)
                .bind(name)
                .bind(order)
                .bind(is_resolved)
                .fetch_one(&pool)
                .await
            }
        };
        let incident_state = state("IncidentState", "Identified", false, 1).await?;
        state("IncidentState", "Resolved", true, 3).await?;
        let alert_state = state("AlertState", "Identified", false, 1).await?;
        state("AlertState", "Resolved", true, 3).await?;
        let severity = |table: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
                    r##"INSERT INTO "{table}" (version, "projectId", name, slug, color, "order")
                        VALUES (1, $1, 'Critical', 'critical', '#ef4444', 1) RETURNING "_id""##
                )))
                .bind(project_id)
                .fetch_one(&pool)
                .await
            }
        };
        let incident_severity = severity("IncidentSeverity").await?;
        let alert_severity = severity("AlertSeverity").await?;
        let incident_id = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (version, "projectId", title, slug,
                   "currentIncidentStateId", "incidentSeverityId")
               VALUES (1, $1, 'Checkout is down', 'checkout-is-down', $2, $3) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(incident_state)
        .bind(incident_severity)
        .fetch_one(&pool)
        .await?;
        let alert_id = sqlx::query_scalar(
            r#"INSERT INTO "Alert" (version, "projectId", title, "currentAlertStateId",
                   "alertSeverityId")
               VALUES (1, $1, 'Checkout is slow', $2, $3) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(alert_state)
        .bind(alert_severity)
        .fetch_one(&pool)
        .await?;
        let audit = Arc::new(RecordingAuditEmitter::default());
        let db = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                audit_emitter: Some(audit.clone()),
                ..PgServiceConfig::default()
            },
        ));
        let channels = Arc::new(Channels::default());
        let messaging: Arc<dyn WorkspaceMessaging> = channels.clone();
        let services = RemediationServices::new(pool.clone(), db, messaging);
        Ok(Some(Self {
            _database: database,
            pool,
            channels,
            audit,
            services,
            project_id,
            incident_id,
            alert_id,
        }))
    }

    /// Whose doing each run of a runbook is in the audit log, the first first: the kind of caller,
    /// and the person.
    pub fn runs_started_by(&self) -> Vec<(String, Option<String>)> {
        let entries = self.audit.events().into_iter();
        let starts = entries
            .filter(|entry| entry.table_name == "RunbookExecution" && entry.operation == "create");
        starts
            .map(|entry| (entry.actor_type, entry.user_id))
            .collect()
    }

    /// A rule of `entity` ("Incident" or "Alert") that has OneUptime AI pick the fix.
    pub async fn ai_rule(&self, entity: &str, name: &str) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "isEnabled",
                   "fixes", "executionMode", "remediationAction", "triggerEntityType",
                   "verificationWindowMinutes")
               VALUES (1, $1, $2, TRUE, TRUE, 'Suggest', 'OneUptimeAI', $3, 20)
               RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(name)
        .bind(entity)
        .fetch_one(&self.pool)
        .await?)
    }

    /// A fix OneUptime AI was to pick under `rule_id` for the open incident or alert of
    /// `entity`: the Planning fix and the RemediationPlan run that picks it, as Node's
    /// `startAiPlanning` made them before the run named its fix.
    pub async fn planning_fix(&self, entity: &str, rule_id: Uuid) -> TestResult<Uuid> {
        let (incident_id, alert_id) = if entity == "Incident" {
            (Some(self.incident_id), None)
        } else {
            (None, Some(self.alert_id))
        };
        let run_id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "attemptCount",
                   "handedBackCount", "triggeredByIncidentId", "triggeredByAlertId")
               VALUES (1, $1, 'RemediationPlan', 'Queued', 0, 0, $2, $3)
               RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(incident_id)
        .bind(alert_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId",
                   "autoRemediationRuleId", "ruleNameSnapshot", "incidentId", "alertId", status,
                   "executionMode", "suggestionType", "aiRunId", "verificationWindowMinutes",
                   "autoResolveOnRecovery")
               SELECT 1, $1, r."_id", LEFT(r.name, 100), $2, $3, 'Planning', r."executionMode",
                      'Runbook', $4, r."verificationWindowMinutes", FALSE
               FROM "AutoRemediationRule" r WHERE r."_id" = $5
               RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(incident_id)
        .bind(alert_id)
        .bind(run_id)
        .bind(rule_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The cloud account `account_id` of the project, whose fixes run in `mode`, and its Cloud AI
    /// agent.
    pub async fn cloud_account(
        &self,
        kind: AiResourceType,
        account_id: &str,
        mode: &str,
    ) -> TestResult<(Uuid, Uuid)> {
        let account: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "CloudAccount" (version, "projectId", name, provider, "accountId",
                   "isAiInvestigationEnabled", "aiRemediationMode")
               VALUES (1, $1, 'prod', $2, $3, TRUE, $4) RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(kind.cloud().ok_or("no cloud")?.key())
        .bind(account_id)
        .bind(mode)
        .fetch_one(&self.pool)
        .await?;
        let agent: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "ResourceAiAgent" (version, "projectId", "resourceType", "resourceId",
                   "resourceIdentifier", "connectionStatus", "lastAliveAt", posture)
               VALUES (1, $1, $2, $3, $4, 'connected', now(),
                   jsonb_build_object('resourceType', $2::text, 'resourceIdentifier', $4::text,
                       'reachable', TRUE, 'allowWrites', TRUE))
               RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(kind.as_str())
        .bind(account)
        .bind(account_id)
        .fetch_one(&self.pool)
        .await?;
        Ok((account, agent))
    }

    /// Lists the resource `id`, with `tags`, in the inventory of the cloud account `account`: its
    /// row.
    pub async fn list_in_account(&self, account: Uuid, id: &str, tags: Value) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "CloudResource" (version, "projectId", name, slug,
                   "resourceIdentifier", "cloudResourceKind", "cloudProvider", "cloudAccountId",
                   "providerResourceId", "cloudTags")
               SELECT 1, a."projectId", 'web', md5($2), md5($2), 'resource', a.provider,
                      a."accountId", $2, $3
                 FROM "CloudAccount" a WHERE a."_id" = $1
               RETURNING "_id""#,
        )
        .bind(account)
        .bind(id)
        .bind(tags)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Ends the AI run `run_id` with `status`, as the queue ended it at `at`.
    pub async fn end_run(&self, run_id: Uuid, status: &str, at: DateTime<Utc>) -> TestResult {
        sqlx::query(
            r#"UPDATE "AIRun" SET "status" = $2, "completedAt" = $3, "updatedAt" = $3
               WHERE "_id" = $1"#,
        )
        .bind(run_id)
        .bind(status)
        .bind(at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The AI run that works out the fix `id`.
    pub async fn run_of(&self, id: Uuid) -> TestResult<Uuid> {
        let run: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "aiRunId" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok(run.ok_or("the fix names no run")?)
    }

    /// The fix `id`'s `columns`, as JSON.
    pub async fn fix(&self, id: Uuid) -> TestResult<Value> {
        Ok(sqlx::query_scalar(
            r#"SELECT to_jsonb(s) FROM "AutoRemediationSuggestion" s WHERE s."_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// What writes on the feeds, and tells the channels.
    pub fn feeds(&self) -> RecordFeeds {
        RecordFeeds::new(DashboardUrl::default(), self.channels.clone())
    }

    /// What the incident's feed says, the first first.
    pub async fn incident_feed(&self) -> TestResult<Vec<Entry>> {
        self.feed(
            "IncidentFeed",
            "incidentFeedEventType",
            "incidentId",
            self.incident_id,
        )
        .await
    }

    /// What the alert's says.
    pub async fn alert_feed(&self) -> TestResult<Vec<Entry>> {
        self.feed("AlertFeed", "alertFeedEventType", "alertId", self.alert_id)
            .await
    }

    async fn feed(
        &self,
        table: &str,
        event_type: &str,
        record: &str,
        id: Uuid,
    ) -> TestResult<Vec<Entry>> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{event_type}" AS "eventType", "feedInfoInMarkdown", "displayColor"
               FROM "{table}" WHERE "{record}" = $1 AND "projectId" = $2
               ORDER BY "postedAt", "createdAt""#
        )))
        .bind(id)
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(Entry {
                    event_type: row.try_get("eventType")?,
                    markdown: row.try_get("feedInfoInMarkdown")?,
                    color: row.try_get("displayColor")?,
                })
            })
            .collect()
    }
}

/// The time the fix kept in `column` of `fix`.
pub fn time_of(fix: &Value, column: &str) -> TestResult<DateTime<Utc>> {
    let at = fix[column].as_str().ok_or(format!("no {column}"))?;
    Ok(DateTime::parse_from_rfc3339(at)?.with_timezone(&Utc))
}

/// Whether `at` is `minutes` after `from`, to the second.
pub fn is_minutes_after(at: DateTime<Utc>, from: DateTime<Utc>, minutes: i64) -> bool {
    (at - from - Duration::minutes(minutes))
        .num_milliseconds()
        .abs()
        < 1_000
}
