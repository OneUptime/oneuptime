//! What is sent to OneUptime is judged by the monitors that watch it: sent as a client sends it,
//! kept as this crate keeps it, and judged as the workers judge it, on live PostgreSQL and
//! ClickHouse.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_ingest::auth::{TelemetryKeyPolicy, TelemetryState};
use ou_ingest::compatible;
use ou_monitor::evaluator::{
    EvaluationError, MonitorStatusWriter, PgMonitorEvaluator, StatusChange, StatusWrite,
};
use ou_monitor::records::MonitorRecords;
use ou_monitor::telemetry_monitor::TelemetryMonitorEvaluator;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Gives a new incident the state a project's incidents start in, as the server's hooks do.
#[derive(Debug)]
struct StartingState {
    state: Uuid,
}

#[async_trait]
impl ModelHooks for StartingState {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        create_by
            .data
            .insert("currentIncidentStateId".to_string(), json!(self.state));
        Ok(OnCreate::new(create_by))
    }
}

/// Keeps a monitor's status in its row.
#[derive(Debug)]
struct Statuses {
    pool: PgPool,
}

#[async_trait]
impl MonitorStatusWriter for Statuses {
    async fn current_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "currentMonitorStatusId"::text FROM "Monitor" WHERE "_id" = $1::uuid"#,
        )
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten())
    }

    async fn last_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        self.current_status(monitor_id).await
    }

    async fn change_status(&self, change: StatusChange) -> Result<StatusWrite, EvaluationError> {
        sqlx::query(
            r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $2::uuid WHERE "_id" = $1::uuid"#,
        )
        .bind(change.monitor_id)
        .bind(change.monitor_status_id)
        .execute(&self.pool)
        .await?;
        Ok(StatusWrite::Written)
    }
}

/// A project whose monitors open incidents, and what judges them.
struct Project {
    pool: PgPool,
    id: Uuid,
    operational: Uuid,
    offline: Uuid,
    severity: Uuid,
    evaluator: PgMonitorEvaluator,
}

impl Project {
    async fn new(pool: PgPool) -> TestResult<Self> {
        let [id, operational, offline, severity, created, resolved] =
            [(); 6].map(|()| Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Shop', 'shop-' || $1::text)"#,
        )
        .bind(id)
        .execute(&pool)
        .await?;
        for (status, name, priority) in
            [(operational, "Operational", 1_i16), (offline, "Offline", 2)]
        {
            sqlx::query(
                r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug",
                       "color", "priority", "isOperationalState", "isOfflineState")
                   VALUES ($1, 1, $2, $3, $3 || $1::text, '#22c55e', $4, $4 = 1, $4 = 2)"#,
            )
            .bind(status)
            .bind(id)
            .bind(name)
            .bind(priority)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug",
                   "color", "order")
               VALUES ($1, 1, $2, 'Critical', 'critical-' || $1::text, '#dc2626', 1)"#,
        )
        .bind(severity)
        .bind(id)
        .execute(&pool)
        .await?;
        for (state, name, order) in [(created, "Created", 1_i16), (resolved, "Resolved", 2)] {
            sqlx::query(
                r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug",
                       "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
                   VALUES ($1, 1, $2, $3, $3 || $1::text, '#ef4444', $4, $4 = 1, FALSE, $4 = 2)"#,
            )
            .bind(state)
            .bind(id)
            .bind(name)
            .bind(order)
            .execute(&pool)
            .await?;
        }
        let mut hooks = PgHookRegistry::new();
        hooks.register("Incident", Arc::new(StartingState { state: created }))?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let evaluator = PgMonitorEvaluator::new(
            pool.clone(),
            Arc::new(Statuses { pool: pool.clone() }),
            MonitorRecords::new(pool.clone(), Arc::new(service), &EnvSource::new()),
            Arc::new(LocalCacheBackend::new(100)),
        );
        Ok(Self {
            pool,
            id,
            operational,
            offline,
            severity,
            evaluator,
        })
    }

    /// A monitor that goes offline and opens an incident when `filters` are met, its step
    /// configured with `step`.
    async fn monitor(&self, kind: &str, step: Value, filters: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut step = step;
        step["id"] = json!("step");
        step["monitorCriteria"] = json!({
            "_type": "MonitorCriteria",
            "value": { "monitorCriteriaInstanceArray": [{
                "_type": "MonitorCriteriaInstance",
                "value": {
                    "id": Uuid::new_v4(),
                    "name": "Down",
                    "filterCondition": "All",
                    "filters": filters,
                    "changeMonitorStatus": true,
                    "monitorStatusId": self.offline,
                    "createIncidents": true,
                    "incidents": [{
                        "id": "incident",
                        "title": "Down",
                        "description": "",
                        "incidentSeverityId": self.severity,
                        "autoResolveIncident": true,
                    }],
                },
            }] },
        });
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug",
                   "monitorType", "currentMonitorStatusId", "monitorSteps")
               VALUES ($1, 1, $2, $3, $3 || $1::text, $3, $4, $5)"#,
        )
        .bind(id)
        .bind(self.id)
        .bind(kind)
        .bind(self.operational)
        .bind(json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": self.operational,
                "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }],
            },
        }))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// How many incidents the project has.
    async fn incidents(&self) -> TestResult<i64> {
        Ok(
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Incident" WHERE "projectId" = $1"#)
                .bind(self.id)
                .fetch_one(&self.pool)
                .await?,
        )
    }
}

async fn answered(app: &Router, request: Request<Body>) -> TestResult<StatusCode> {
    Ok(app.clone().oneshot(request).await?.status())
}

/// A log monitor on the level Error opens its incident for an error line Promtail sent, whose
/// level stands in the line alone (#16923).
#[tokio::test]
async fn a_log_monitor_on_errors_opens_an_incident_for_a_line_pushed_the_loki_way() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3", "MonitorLogV4"]).await?);
    let project = Project::new(pool.clone()).await?;
    let monitor = project
        .monitor(
            "Logs",
            json!({ "logMonitor": { "severityTexts": ["Error"], "lastXSecondsOfLogs": 300 } }),
            json!([{ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 }]),
        )
        .await?;
    let evaluator =
        TelemetryMonitorEvaluator::new(pool, clickhouse.clone(), project.evaluator.clone());

    let (state, store, stored, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        "key",
        project.id.to_string(),
        "loki-key",
    ));
    let app = compatible::router(state);
    for (line, incidents) in [
        (r#"level=info msg="paid""#, 0),
        (r#"ts=1 level=error msg="payment failed""#, 1),
    ] {
        let sent = Utc::now();
        let nanoseconds = sent.timestamp_nanos_opt().unwrap_or_default().to_string();
        let push = json!({ "streams": [{
            "stream": { "job": "checkout" },
            "values": [[nanoseconds, line]],
        }] });
        let request = Request::builder()
            .method(Method::POST)
            .uri("/loki/api/v1/push")
            .header("authorization", "Bearer loki-key")
            .header("content-type", "application/json")
            .body(Body::from(push.to_string()))?;
        assert_eq!(answered(&app, request).await?, StatusCode::NO_CONTENT);
        let row = stored
            .rows_for_table("LogItemV3")
            .pop()
            .ok_or("the log is stored")?;
        clickhouse
            .insert_json_each_row_bytes("LogItemV3", row.to_string().as_bytes())
            .await?;
        evaluator
            .evaluate_monitor(monitor, sent + ChronoDuration::seconds(1))
            .await?;
        assert_eq!(project.incidents().await?, incidents, "{line}");
    }
    Ok(())
}
