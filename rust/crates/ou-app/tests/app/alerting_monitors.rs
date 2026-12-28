//! Monitors that open an alert of their own name once their criterion is met, judged as a worker
//! judges them on what telemetry is stored then.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use chrono::Utc;
use ou_app::features::Composition;
use ou_monitor::evaluator::{
    EvaluationError, MonitorStatusWriter, PgMonitorEvaluator, StatusChange, StatusWrite,
};
use ou_monitor::records::MonitorRecords;
use ou_monitor::telemetry_monitor::TelemetryMonitorEvaluator;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{TestResult, LIMIT};

/// Keeps no monitor's status: what is asked here is which alerts were opened.
#[derive(Debug)]
struct NoStatuses;

#[async_trait]
impl MonitorStatusWriter for NoStatuses {
    async fn current_status(&self, _: &str) -> Result<Option<String>, EvaluationError> {
        Ok(None)
    }

    async fn last_status(&self, _: &str) -> Result<Option<String>, EvaluationError> {
        Ok(None)
    }

    async fn change_status(&self, _: StatusChange) -> Result<StatusWrite, EvaluationError> {
        Ok(StatusWrite::Written)
    }
}

/// Judges `monitor` as a worker does, on what is stored now. A server that judges it at the same
/// moment is waited for, as one worker waits for another.
pub async fn judged(monitor: Uuid, worker: &Composition) -> TestResult {
    let pool = worker.datastores.postgres.clone();
    let records = MonitorRecords::new(pool.clone(), worker.database.service(), &worker.env);
    let lock = worker.datastores.distributed_lock();
    let evaluator = PgMonitorEvaluator::new(pool.clone(), Arc::new(NoStatuses), records, lock);
    let clickhouse = worker.datastores.clickhouse.clone();
    let evaluator = TelemetryMonitorEvaluator::new(pool, clickhouse, evaluator);
    let started = Instant::now();
    loop {
        match evaluator.evaluate_monitor(monitor, Utc::now()).await {
            Ok(_) => return Ok(()),
            Err(EvaluationError::Locked(_)) if started.elapsed() < LIMIT => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// The monitors of a project, and what the alerts that they open need.
pub struct AlertingMonitors {
    pool: PgPool,
    project: Uuid,
    status: Uuid,
    severity: Uuid,
}

impl AlertingMonitors {
    pub async fn of(pool: &PgPool, project: Uuid) -> TestResult<Self> {
        let (status, severity) = sqlx::query_as(
            r##"WITH status AS (
                   INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
                   VALUES (1, $1, 'Operational', 'operational-' || $1::text, '#22c55e', 1, TRUE) RETURNING "_id"
               ), severity AS (
                   INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
                   VALUES (1, $1, 'High', 'high-' || $1::text, '#ef4444', 1) RETURNING "_id"
               ), states AS (
                   INSERT INTO "AlertState" (version, "projectId", name, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
                   VALUES (1, $1, 'Identified', '#ef4444', 1, TRUE, FALSE, FALSE),
                          (1, $1, 'Resolved', '#22c55e', 2, FALSE, FALSE, TRUE)
               )
               SELECT status."_id", severity."_id" FROM status, severity"##,
        )
        .bind(project)
        .fetch_one(pool)
        .await?;
        Ok(Self {
            pool: pool.clone(),
            project,
            status,
            severity,
        })
    }

    /// A monitor of this kind that opens an alert when `filter` is met by what its one step reads.
    /// The step goes by the name it is saved under (`metricMonitor`, `hostMonitor`, ...).
    pub async fn add(
        &self,
        name: &str,
        kind: &str,
        (step_name, step): (&str, Value),
        filter: Value,
    ) -> TestResult<Uuid> {
        let criteria = json!({
            "id": "criteria",
            "name": name,
            "filterCondition": "All",
            "filters": [filter],
            "createAlerts": true,
            "alerts": [{
                "id": "alert",
                "title": name,
                "description": "",
                "alertSeverityId": self.severity,
                "autoResolveAlert": true,
            }],
        });
        let steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": self.status,
                "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
                    "id": "step",
                    step_name: step,
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": [
                            { "_type": "MonitorCriteriaInstance", "value": criteria },
                        ] },
                    },
                } }],
            },
        });
        let monitor = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId", "monitorSteps")
               VALUES ($1, 1, $2, $3, $1::text, $4, $5, $6)"#,
        )
        .bind(monitor)
        .bind(self.project)
        .bind(name)
        .bind(kind)
        .bind(self.status)
        .bind(steps)
        .execute(&self.pool)
        .await?;
        Ok(monitor)
    }

    /// Judges `monitor` as a worker does, and returns the titles of the alerts it has opened.
    pub async fn judge(&self, monitor: Uuid, worker: &Composition) -> TestResult<Vec<String>> {
        judged(monitor, worker).await?;
        let titles =
            sqlx::query_scalar(r#"SELECT "title" FROM "Alert" WHERE "monitorId" = $1 ORDER BY 1"#);
        Ok(titles.bind(monitor).fetch_all(&self.pool).await?)
    }
}
