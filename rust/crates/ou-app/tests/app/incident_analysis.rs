//! An incident that OneUptime AI analysed, on a server as `ou_app::compose` builds it: how long
//! it waited is among the metrics that a person charts (#17978), and what is around it is told
//! before the first question (#17985).

use std::sync::Arc;

use async_trait::async_trait;
use axum::http::StatusCode;
use ou_ai::run_limits::PgAiRunLimitsReader;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::store::{LlmLogRecord, LlmLogStatus};
use ou_ai::{
    execute_queued_ai_run, QueuedRunServices, StopReason, AI_INCIDENT_INVESTIGATION_FEATURE,
};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::DbError;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::data_observability_agent::ENCRYPTION_SECRET;
use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, rows_once, signed_in_owner,
    Services, TestResult,
};

const METRIC: &str = "oneuptime.incident.time-to-rca";

/// A model that answers at once, whatever it is asked, and keeps what it was asked.
#[derive(Debug, Default)]
struct AnswersAtOnce {
    asked: Mutex<Vec<AiLogRequest>>,
}

impl AnswersAtOnce {
    /// What the investigation of an incident is asked first.
    fn first_question(&self) -> TestResult<String> {
        let asked = self.asked.lock();
        let first = asked
            .iter()
            .find(|request| request.feature == AI_INCIDENT_INVESTIGATION_FEATURE);
        let question = first.and_then(|request| request.messages.get(1));
        let question = question.ok_or("the model was not asked")?;
        Ok(question.content.clone())
    }
}

#[async_trait]
impl ProjectLlm for AnswersAtOnce {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.total_tokens = 100;
        self.asked.lock().push(request);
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

/// Does the investigation `run`, as a worker of its queue does.
async fn investigate(pool: &PgPool, run: Uuid, model: &Arc<AnswersAtOnce>) -> TestResult {
    let worker = QueuedRunServices {
        pool: pool.clone(),
        clickhouse: None,
        project_llm: Arc::clone(model) as Arc<dyn ProjectLlm>,
        run_limits: Arc::new(PgAiRunLimitsReader::new(pool.clone())),
        external_mcp: None,
        model_service: None,
        remediation: None,
        recording_sample_percent: 0,
    };
    execute_queued_ai_run(&worker, Some(run), None, None).await?;
    Ok(())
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
        investigate(&pool, run, &Arc::default()).await?;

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

/// The open case that names the host of an incident is told, and what is down on its cloud; a case
/// that is set apart from a reader of the incident is not.
#[test]
fn an_investigation_is_told_which_case_names_its_host_and_what_is_down_on_its_cloud() -> TestResult
{
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let env = services.env(&[("ENCRYPTION_SECRET", ENCRYPTION_SECRET)]);
        let pool = services.db.connect().await?;
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;

        let [project, incident, run, host] = [(); 4].map(|()| Uuid::new_v4());
        let [cloud, case, payroll] = [(); 3].map(|()| Uuid::new_v4());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r##"INSERT INTO "Project" ("_id", version, name, slug)
                VALUES ('{project}', 1, 'Shop', 'shop-{project}');
                INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState")
                VALUES ('{project}', 1, '{project}', 'Investigating', 'investigating', '#ef4444', 1, TRUE);
                INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order")
                VALUES ('{project}', 1, '{project}', 'Sev1', 'sev1', '#ef4444', 1);
                INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
                VALUES ('{incident}', 1, '{project}', 'Checkout is down', 'checkout-is-down', '{project}', '{project}'),
                       ('{payroll}', 1, '{project}', 'Payroll was read', 'payroll-was-read', '{project}', '{project}');
                INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier")
                VALUES ('{host}', 1, '{project}', 'web-1', 'web-1', 'web-1');
                INSERT INTO "IncidentHost" ("incidentId", "hostId") VALUES ('{incident}', '{host}');
                INSERT INTO "OpenStackCloud" ("_id", version, "projectId", name, slug)
                VALUES ('{cloud}', 1, '{project}', 'prod-eu', 'prod-eu');
                INSERT INTO "IncidentOpenStackCloud" ("incidentId", "openStackCloudId")
                VALUES ('{incident}', '{cloud}');
                INSERT INTO "OpenStackResource" (version, "projectId", "openStackCloudId", kind, "externalId", name, "regionName", "hypervisorName", status, "instanceCount", "lastSeenAt")
                VALUES (1, '{project}', '{cloud}', 'Hypervisor', 'RegionOne/compute-01', 'compute-01', 'RegionOne', 'compute-01', 'down', 3, now());
                INSERT INTO "SecurityCaseStatus" ("_id", version, "projectId", name, slug, color, "order", "isNewStatus")
                VALUES ('{project}', 1, '{project}', 'New', 'new', '#ef4444', 1, TRUE);
                INSERT INTO "SecurityCasePriority" ("_id", version, "projectId", name, slug, color, "order")
                VALUES ('{project}', 1, '{project}', 'High', 'high', '#f97316', 2);
                INSERT INTO "SecurityCase" ("_id", version, "projectId", title, "caseNumberWithPrefix", "securityCaseStatusId", "securityCasePriorityId", "incidentId", entities, "lastDetectedAt")
                VALUES ('{case}', 1, '{project}', 'Brute force on web-1', 'SC-2', '{project}', '{project}', NULL, '[{{"type": "Host", "value": "WEB-1"}}]', now()),
                       ('{payroll}', 1, '{project}', 'Payroll was read on web-1', 'SC-3', '{project}', '{project}', '{payroll}', '[{{"type": "Host", "value": "web-1"}}]', now());
                INSERT INTO "Label" ("_id", version, "projectId", name, slug, color)
                VALUES ('{payroll}', 1, '{project}', 'Payroll', 'payroll', '#000000');
                INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ('{payroll}', '{payroll}');
                INSERT INTO "Team" ("_id", version, "projectId", name, slug)
                VALUES ('{payroll}', 1, '{project}', 'Payroll', 'payroll');
                INSERT INTO "TeamPermission" ("_id", version, "projectId", "teamId", permission, scope, "isBlockPermission")
                VALUES ('{payroll}', 1, '{project}', '{payroll}', 'ReadSecurityCase', 'All', FALSE);
                INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ('{payroll}', '{payroll}');
                INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByIncidentId", "startedAt")
                VALUES ('{run}', 1, '{project}', 'Investigation', 'Running', '{incident}', now());"##
        )))
        .execute(&pool)
        .await?;

        let model = Arc::new(AnswersAtOnce::default());
        investigate(&pool, run, &model).await?;
        let question = model.first_question()?;
        for told in [
            format!("- SC-2 (securityCaseId \"{case}\") \"Brute force on web-1\" - status \"New\", priority \"High\", naming the host \"web-1\" (resourceId \"{host}\")."),
            "What reads as down, failed or full on OpenStack cloud \"prod-eu\" right now".to_string(),
            "- Hypervisor \"compute-01\" on \"RegionOne\": down, holding 3 instances.".to_string(),
        ] {
            assert!(question.contains(&told), "{told}\nis not in:\n{question}");
        }
        assert!(!question.contains("SC-3"), "{question}");
        Ok(())
    })
}
