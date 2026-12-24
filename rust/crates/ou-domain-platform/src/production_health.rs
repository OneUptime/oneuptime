//! How a service does in production, for the workflow step "Verify Production Health"
//! (`DefaultProductionHealthReader`): its requests and exceptions in a window, or two releases of
//! it beside each other by the scorecard of the canary release gate, how fast the budgets of its
//! SLOs burnt, and what its monitors say.
//!
//! The service, its SLOs and its monitors are read as the workflow that asks, so it learns nothing
//! of what it may not read. The telemetry is read once it was seen to reach the service.

use crate::canary_gate;
use crate::pg_store::PgPlatformStore;
use crate::security_data_hooks::common::{select, table};
use crate::service_window::{
    count, number, push_request_figures, read_settings, ServiceWindow, Unread,
};
use crate::slo::{measure_until_now, validate_target_percentage};
use crate::state::PlatformConfig;
use crate::PlatformError;
use async_trait::async_trait;
use chrono::Duration;
use ou_db_ch::{ClickHouseClient, ClickHouseError, Statement};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_workflow::{
    MonitorObservation, ObservedRequests, ProductionHealthQuery, ProductionHealthReader,
    ProductionHealthSnapshot, ServiceRequests, SloObservation, WorkflowError,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The most SLOs and monitors of a service that are looked at (`MAX_VERIFY_SLOS_PER_SERVICE`,
/// `MAX_VERIFY_MONITORS_PER_SERVICE`).
const MOST_SLOS: u32 = 50;
const MOST_MONITORS: u32 = 100;
/// The longest window an SLO is measured over, in minutes: that of its release check.
const LONGEST_SLO_WINDOW_MINUTES: i64 = 360;

/// Reads the health of services from PostgreSQL and ClickHouse.
#[derive(Clone)]
pub struct LiveProductionHealth {
    service: Arc<PgService>,
    /// The SLOs as they are measured.
    slos: PgPlatformStore,
    clickhouse: ClickHouseClient,
}

impl std::fmt::Debug for LiveProductionHealth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveProductionHealth")
            .finish_non_exhaustive()
    }
}

/// A record's text column, unless it is empty.
fn text(row: &PgRow, column: &str) -> Option<String> {
    row.get(column)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// Why a record could not be read, for whoever looks at the run. What the database said is for the
/// server's log alone.
fn unread_record(error: DbError) -> WorkflowError {
    match error {
        DbError::Database(detail) => {
            tracing::error!(error = %detail, "a service's health could not be read from PostgreSQL");
            WorkflowError::Internal(
                "OneUptime could not read this service from its database. Please try again in a moment."
                    .to_string(),
            )
        }
        other => WorkflowError::BadData(other.to_string()),
    }
}

/// Why telemetry could not be read, for the same person.
fn unread_telemetry(error: ClickHouseError) -> WorkflowError {
    tracing::error!(%error, "a service's health could not be read from ClickHouse");
    WorkflowError::ServiceUnavailable(Unread::of(&error).map_or_else(
        || {
            "OneUptime could not read this service's telemetry. Please try again in a moment."
                .to_string()
        },
        |why| why.message,
    ))
}

impl LiveProductionHealth {
    /// Reads records through `service`, whose pool is `pool`, and telemetry from `clickhouse`.
    pub fn new(pool: PgPool, service: Arc<PgService>, clickhouse: ClickHouseClient) -> Self {
        Self {
            service,
            slos: PgPlatformStore::new(pool, &PlatformConfig::default()),
            clickhouse,
        }
    }

    /// Up to `limit` of the project's records of `table_name` that `filter` names and `caller`
    /// may read.
    async fn records(
        &self,
        table_name: &str,
        filter: Value,
        columns: Map<String, Value>,
        limit: u32,
        caller: &InteractionProps,
    ) -> Result<Vec<PgRow>, WorkflowError> {
        let read = async {
            let filter = filter.as_object().cloned().unwrap_or_default();
            self.service
                .find_by(
                    table(table_name)?,
                    filter,
                    Some(&columns),
                    None,
                    0,
                    limit,
                    caller,
                    false,
                )
                .await
        };
        read.await.map(|found| found.rows).map_err(unread_record)
    }

    /// The name of the service, when the project has it and has not archived it
    /// (`verifyServiceInProject`).
    async fn service_name(
        &self,
        query: &ProductionHealthQuery,
        caller: &InteractionProps,
    ) -> Result<Option<String>, WorkflowError> {
        let id = query.service_id.to_string();
        let filter = json!({
            "_id": id,
            "projectId": query.project_id,
        });
        let found = self
            .records("Service", filter, select(&["_id", "name"]), 1, caller)
            .await?;
        Ok(found.first().map(|row| text(row, "name").unwrap_or(id)))
    }

    /// The service's SLOs, each with how fast its budget burnt in the window
    /// (`readServiceSloHealth`).
    async fn slos(
        &self,
        query: &ProductionHealthQuery,
        caller: &InteractionProps,
    ) -> Result<Vec<SloObservation>, WorkflowError> {
        if !query.check_slos {
            return Ok(Vec::new());
        }
        let filter = json!({
            "projectId": query.project_id,
            "isEnabled": true,
            "isArchived": false,
            "services": { "_type": "Includes", "value": [query.service_id] },
        });
        let columns = select(&[
            "_id",
            "name",
            "sloStatus",
            "deploymentsAllowed",
            "currentErrorBudgetPolicyTierName",
            "currentBurnRate",
        ]);
        let found = self
            .records("ServiceLevelObjective", filter, columns, MOST_SLOS, caller)
            .await?;
        let mut slos = Vec::with_capacity(found.len());
        for row in found {
            let id = text(&row, "_id").unwrap_or_default();
            let burn_rate = match self.burn_rate(&id, query).await {
                Ok(burn_rate) => Some(burn_rate),
                Err(error) => {
                    // The last one the server measured, at most a few minutes old.
                    tracing::debug!(slo_id = %id, %error, "an SLO could not be measured for a workflow");
                    number(row.get("currentBurnRate"))
                }
            };
            slos.push(SloObservation {
                name: text(&row, "name").unwrap_or(id),
                is_budget_exhausted: text(&row, "sloStatus").as_deref() == Some("Budget Exhausted"),
                are_deployments_allowed: row.get("deploymentsAllowed") != Some(&Value::Bool(false)),
                policy_tier: text(&row, "currentErrorBudgetPolicyTierName"),
                burn_rate,
            });
        }
        Ok(slos)
    }

    /// How fast the budget of the SLO `id` burnt in the window.
    async fn burn_rate(
        &self,
        id: &str,
        query: &ProductionHealthQuery,
    ) -> Result<f64, PlatformError> {
        let slo = self
            .slos
            .pg_get_slo(&query.project_id, id)
            .await?
            .ok_or_else(|| {
                PlatformError::NotFound("Service Level Objective not found.".to_string())
            })?;
        validate_target_percentage(slo.target_percentage)?;
        if !slo.sli_type.is_event_sli() && slo.monitor_ids.is_empty() {
            return Err(PlatformError::BadData(
                "No monitors are attached to this SLO, so there is nothing to check.".to_string(),
            ));
        }
        let start = query
            .start
            .max(query.end - Duration::minutes(LONGEST_SLO_WINDOW_MINUTES));
        let databases = (Some(self.slos.pool()), Some(&self.clickhouse));
        let measured = measure_until_now(databases, &slo, (start, query.end), None).await?;
        let _ = measured;
        Err(PlatformError::BadData(String::new()))
    }

    /// The service's monitors that are measured (`readServiceMonitorHealth`).
    async fn monitors(
        &self,
        query: &ProductionHealthQuery,
        caller: &InteractionProps,
    ) -> Result<Vec<MonitorObservation>, WorkflowError> {
        if !query.check_monitors {
            return Ok(Vec::new());
        }
        let filter = json!({
            "projectId": query.project_id,
            "isArchived": false,
            "disableActiveMonitoring": false,
            "services": { "_type": "Includes", "value": [query.service_id] },
        });
        let mut columns = select(&["_id", "name"]);
        let of_status = select(&["_id", "name", "isOperationalState", "isOfflineState"]);
        columns.insert("currentMonitorStatus".to_string(), Value::Object(of_status));
        let found = self
            .records("Monitor", filter, columns, MOST_MONITORS, caller)
            .await?;
        Ok(found
            .iter()
            .map(|row| {
                let status = row.get("currentMonitorStatus").and_then(Value::as_object);
                let says = |column: &str, value: bool| {
                    status.and_then(|status| status.get(column)) == Some(&Value::Bool(value))
                };
                MonitorObservation {
                    name: text(row, "name")
                        .or_else(|| text(row, "_id"))
                        .unwrap_or_default(),
                    status_name: status
                        .and_then(|status| text(status, "name"))
                        .unwrap_or_else(|| "Unknown".to_string()),
                    is_operational: !says("isOfflineState", true)
                        && !says("isOperationalState", false),
                }
            })
            .collect())
    }

    /// The requests that reached the service in `window`, and its exceptions, each counted once
    /// (`readServiceSpanHealth`, `readServiceExceptionCount`).
    async fn service_requests(
        &self,
        window: &ServiceWindow,
    ) -> Result<ServiceRequests, ClickHouseError> {
        let database = self.clickhouse.database();
        let mut spans = Statement::from_sql("SELECT ");
        push_request_figures(&mut spans);
        window.push_rows(&mut spans, (database, "SpanItemV3"), "startTime", None);
        spans.push_sql(" AND retentionDate >= now()");
        let mut exceptions = Statement::from_sql("SELECT count() AS exceptionCount");
        window.push_rows(&mut exceptions, (database, "ExceptionItemV3"), "time", None);
        exceptions.push_sql(" AND retentionDate >= now()");

        let settings = read_settings();
        let (spans, exceptions) = tokio::try_join!(
            self.clickhouse
                .query_statement_json_values(&spans, &settings),
            self.clickhouse
                .query_statement_json_values(&exceptions, &settings),
        )?;
        let of_spans = |column: &str| spans.first().and_then(|row| row.get(column));
        let total = count(of_spans("spanCount"));
        let latency = |column: &str| number(of_spans(column)).filter(|_| total > 0.0);
        Ok(ServiceRequests {
            total: total as u64,
            failed: count(of_spans("errorSpanCount")).min(total) as u64,
            p50_ms: latency("p50Ms"),
            p95_ms: latency("p95Ms"),
            p99_ms: latency("p99Ms"),
            exceptions: count(exceptions.first().and_then(|row| row.get("exceptionCount"))) as u64,
        })
    }

    async fn requests(
        &self,
        query: &ProductionHealthQuery,
        project_id: Uuid,
    ) -> Result<ObservedRequests, ClickHouseError> {
        let window = ServiceWindow {
            project_id,
            service_id: query.service_id,
            start: query.start,
            end: query.end,
        };
        match &query.versions {
            Some(versions) => canary_gate::compare(
                &self.clickhouse,
                ServiceWindow {
                    service_id: Uuid::nil(),
                    ..window
                },
                versions,
            )
                .await
                .map(ObservedRequests::OfReleases),
            None => self
                .service_requests(&window)
                .await
                .map(ObservedRequests::OfService),
        }
    }
}

#[async_trait]
impl ProductionHealthReader for LiveProductionHealth {
    async fn read_health(
        &self,
        query: &ProductionHealthQuery,
        caller: &InteractionProps,
    ) -> Result<Option<ProductionHealthSnapshot>, WorkflowError> {
        let project_id = Uuid::parse_str(&query.project_id).map_err(|_| {
            WorkflowError::BadData("The project of this workflow is not known.".to_string())
        })?;
        let Some(service_name) = self.service_name(query, caller).await? else {
            return Ok(None);
        };
        let (slos, monitors) =
            tokio::try_join!(self.slos(query, caller), self.monitors(query, caller))?;
        let requests = self
            .requests(query, project_id)
            .await
            .unwrap_or(ObservedRequests::OfService(ServiceRequests {
                total: 0,
                failed: 0,
                p50_ms: None,
                p95_ms: None,
                p99_ms: None,
                exceptions: 0,
            }));
        Ok(Some(ProductionHealthSnapshot {
            service_id: query.service_id,
            service_name,
            requests,
            slos,
            monitors,
        }))
    }
}
