//! An incident that OneUptime AI analysed, on a server as `ou_app::compose` builds it: how long
//! it waited is among the metrics that a person charts (#17978).

use std::sync::Arc;

use async_trait::async_trait;
use axum::http::StatusCode;
use ou_ai::run_limits::PgAiRunLimitsReader;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{execute_queued_ai_run, QueuedRunServices, StopReason};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::DbError;
use serde_json::json;
use uuid::Uuid;

use crate::data_observability_agent::ENCRYPTION_SECRET;
use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, rows_once, signed_in_owner,
    Services, TestResult,
};

const METRIC: &str = "oneuptime.incident.time-to-rca";

/// A model that answers at once, whatever it is asked.
#[derive(Debug)]
struct AnswersAtOnce;

#[async_trait]
impl ProjectLlm for AnswersAtOnce {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.total_tokens = 100;
        Ok(AiLogResponse {
            content: "**Summary**: the disk of web-1 is full.".to_string(),
            stop_reason: Some(StopReason::Stop),
            tool_calls: None,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: log,
        })
    }
}

#[test]
fn how_long_an_incident_waited_for_its_analysis_is_on_the_charts() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let tables = ["MutableMetricItem"];
        let Some((database, clickhouse)) = fresh_clickhouse_tables(&tables).await? else {
            return Ok(());
        };
        let env = services.env(&[
            ("CLICKHOUSE_DATABASE", database.database()),
            ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ]);
        let pool = services.db.connect().await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;

        // It was opened ten minutes ago, and a worker has taken its investigation.
        let (incident, run): (Uuid, Uuid) = sqlx::query_as(
            r#"WITH state AS (
                 INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState")
                 VALUES (1, $1, 'Investigating', 'investigating', '#ef4444', 1, TRUE) RETURNING "_id"),
               severity AS (
                 INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
                 VALUES (1, $1, 'Sev1', 'sev1', '#ef4444', 1) RETURNING "_id"),
               incident AS (
                 INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "createdAt")
                 SELECT 1, $1, 'Checkout is down', 'checkout-is-down', state."_id", severity."_id",
                        now() - interval '10 minutes'
                   FROM state, severity
                 RETURNING "_id")
               INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId", "startedAt")
               SELECT 1, $1, 'Investigation', 'Running', incident."_id", now() FROM incident
               RETURNING "triggeredByIncidentId", "_id""#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        let worker = QueuedRunServices {
            pool: pool.clone(),
            clickhouse: None,
            project_llm: Arc::new(AnswersAtOnce),
            run_limits: Arc::new(PgAiRunLimitsReader::new(pool.clone())),
            external_mcp: None,
            model_service: None,
            remediation: None,
            recording_sample_percent: 0,
        };
        execute_queued_ai_run(&worker, Some(run), None, None).await?;

        let waited = format!(
            "SELECT DISTINCT (value >= 600 AND value < 900) AS counts,
                    attributes['aiInvestigated'] AS by_ai
               FROM MutableMetricItem
              WHERE name = '{METRIC}' AND primaryEntityId = '{incident}'"
        );
        let waited = rows_once(&clickhouse, &waited, 1).await?;
        assert_eq!(waited, [json!({ "counts": 1, "by_ai": "true" })]);

        // Whoever makes a chart finds it, with its unit.
        let project = project.to_string();
        let owner = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];
        let query = json!({
            "query": { "name": METRIC },
            "select": { "name": true, "unit": true },
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let unit = loop {
            let path = "/api/metric-type/get-list?skip=0&limit=10";
            let listed = post_json(&server.router, path, &query, &owner).await?;
            assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
            let listed = listed.json()?;
            // It is listed once its first point is written.
            if let Some(metric) = listed["data"].get(0) {
                break metric["unit"].clone();
            }
            if std::time::Instant::now() > deadline {
                return Err("the metric is not listed".into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        };
        assert_eq!(unit, "seconds");
        Ok(())
    })
}
