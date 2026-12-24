//! What OneUptime AI's investigations tell the people of a project, on PostgreSQL
//! (`OU_TEST_PG_URL`; skipped without it): a run is worked off as the server's worker does it,
//! with a model that follows a script.

mod chat_products;
mod in_chat;

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{
    execute_queued_ai_run, LLMToolCall, PgAiRunLimitsReader, QueuedRunServices, StopReason,
    AI_CONFIDENCE_CLASSIFICATION_FEATURE, AI_INVESTIGATION_TLDR_FEATURE,
};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::DbError;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

type Failure = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), Failure>;

/// What the investigation's model does next. Past the end of its script it writes [`REPORT`].
#[derive(Debug, Clone)]
enum Step {
    /// Calls a tool with these arguments.
    Tool(&'static str, Value),
}

/// The report the model writes.
const REPORT: &str = "**Summary**: Checkout is down, its connection pool is exhausted [C1].\n\n**Most likely root cause**: A leak in the pool [C1].\n\n**Suggested next steps**: Restart checkout.";

/// The project's AI service. The investigation's model follows its script, and the check of
/// whether the report names a cause answers `verdict`.
#[derive(Debug)]
struct ScriptedModel {
    script: Mutex<VecDeque<Step>>,
    verdict: &'static str,
}

impl ScriptedModel {
    /// One that reads something before it reports, so that its report can be sure of a cause.
    fn that_reads(verdict: &'static str) -> Arc<Self> {
        Self::following([Step::Tool("query_incidents", json!({}))], verdict)
    }

    fn following(script: impl IntoIterator<Item = Step>, verdict: &'static str) -> Arc<Self> {
        Arc::new(Self {
            script: Mutex::new(script.into_iter().collect()),
            verdict,
        })
    }
}

#[async_trait]
impl ProjectLlm for ScriptedModel {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let step = match request.feature.as_str() {
            AI_INVESTIGATION_TLDR_FEATURE => Err("Checkout's connection pool is exhausted."),
            AI_CONFIDENCE_CLASSIFICATION_FEATURE => Err(self.verdict),
            _ => self.script.lock().pop_front().ok_or(REPORT),
        };
        let (content, tool_calls) = match step {
            Err(said) => (said.to_string(), None),
            Ok(Step::Tool(name, arguments)) => {
                let call = LLMToolCall {
                    id: format!("call-{name}"),
                    name: name.to_string(),
                    arguments: arguments.as_object().cloned().unwrap_or_default(),
                    arguments_parse_error: None,
                };
                (String::new(), Some(vec![call]))
            }
        };
        Ok(AiLogResponse {
            content,
            stop_reason: Some(if tool_calls.is_some() {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            }),
            tool_calls,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(request.project_id, LlmLogStatus::Success),
        })
    }
}

/// A project with the states and severities its incidents and alerts need.
struct World {
    _database: TestPgDatabase,
    pool: PgPool,
    project: Uuid,
}

impl World {
    async fn new() -> Result<Option<Self>, Failure> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        // Where a message waits while its record's first one is not out yet.
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let project = Uuid::new_v4();
        let world = Self {
            _database: database,
            pool,
            project,
        };
        for sql in [
            r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi")
               VALUES ($1, 1, 'Shop', 'shop', TRUE)"#,
            r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
               VALUES (1, $1, 'Identified', 'identified', '#ef4444', 1, TRUE)"#,
            r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Critical', 'critical', '#ef4444', 1)"#,
            r#"INSERT INTO "AlertState" (version, "projectId", name, color, "order", "isCreatedState")
               VALUES (1, $1, 'Firing', '#ef4444', 1, TRUE)"#,
            r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Critical', 'critical', '#ef4444', 1)"#,
        ] {
            sqlx::query(sql).bind(project).execute(&world.pool).await?;
        }
        Ok(Some(world))
    }

    async fn incident(&self, title: &str, is_private: bool) -> Result<WorkspaceRecord, Failure> {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Incident" (version, "projectId", title, slug, "isPrivate",
                   "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId",
                   "incidentSeverityId", "declaredAt")
               SELECT 1, $1, $2, $3, $4, 42, 'INC-42', state."_id", severity."_id", now()
                 FROM "IncidentState" state, "IncidentSeverity" severity
                WHERE state."projectId" = $1 AND severity."projectId" = $1
               RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(title)
        .bind(format!("incident-{}", Uuid::new_v4().simple()))
        .bind(is_private)
        .fetch_one(&self.pool)
        .await?;
        Ok(self.record(WorkspaceEventType::Incident, id))
    }

    async fn alert(&self, title: &str) -> Result<WorkspaceRecord, Failure> {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Alert" (version, "projectId", title, "alertNumber",
                   "alertNumberWithPrefix", "currentAlertStateId", "alertSeverityId")
               SELECT 1, $1, $2, 7, 'ALR-7', state."_id", severity."_id"
                 FROM "AlertState" state, "AlertSeverity" severity
                WHERE state."projectId" = $1 AND severity."projectId" = $1
               RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(title)
        .fetch_one(&self.pool)
        .await?;
        Ok(self.record(WorkspaceEventType::Alert, id))
    }

    fn record(&self, event_type: WorkspaceEventType, id: Uuid) -> WorkspaceRecord {
        WorkspaceRecord::new(self.project.to_string(), event_type, id.to_string())
    }

    /// Works off an investigation of `record`, as a worker that claimed it does: its run.
    async fn investigate(
        &self,
        record: &WorkspaceRecord,
        model: &Arc<ScriptedModel>,
    ) -> Result<Uuid, Failure> {
        let subject = match record.event_type {
            WorkspaceEventType::Alert => "triggeredByAlertId",
            _ => "triggeredByIncidentId",
        };
        let run: Uuid = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "{subject}", "startedAt")
               VALUES (1, $1, 'Investigation', 'Running', $2::uuid, now()) RETURNING "_id""#
        )))
        .bind(self.project)
        .bind(&record.id)
        .fetch_one(&self.pool)
        .await?;
        let services = QueuedRunServices {
            pool: self.pool.clone(),
            clickhouse: None,
            project_llm: Arc::clone(model) as Arc<dyn ProjectLlm>,
            run_limits: Arc::new(PgAiRunLimitsReader::new(self.pool.clone())),
            external_mcp: None,
            model_service: None,
            remediation: None,
            recording_sample_percent: 0,
        };
        execute_queued_ai_run(&services, Some(run), None, Some(self.project)).await?;
        Ok(run)
    }

    /// The analyses on a record's timeline: each one's words, and the run it came from.
    async fn analyses_of(
        &self,
        record: &WorkspaceRecord,
    ) -> Result<Vec<(String, Option<Uuid>)>, Failure> {
        let (table, subject, event_type) = match record.event_type {
            WorkspaceEventType::Alert => ("AlertFeed", "alertId", "alertFeedEventType"),
            _ => ("IncidentFeed", "incidentId", "incidentFeedEventType"),
        };
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "feedInfoInMarkdown", "aiRunId" FROM "{table}"
                WHERE "{subject}" = $1::uuid AND "{event_type}" = 'RootCause'
                ORDER BY "postedAt""#
        )))
        .bind(&record.id)
        .fetch_all(&self.pool)
        .await?)
    }
}
