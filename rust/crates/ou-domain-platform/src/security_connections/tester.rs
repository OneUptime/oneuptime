//! Test connection (`SecurityEventConnectionTester.ts`): the product's own checks, what the
//! installation says of itself and the connection's schedule, as one report.

use super::connection::Connection;
use super::platform_health::{
    alerts_received_check, platform_checks, schedule_check, PlatformStatus,
};
use super::run::{RunStatus, RunType, ACTIVE_STATUSES};
use super::SecurityConnections;
use crate::security_data_hooks::common::now;
use ou_security_connectors::{
    iso, CheckStatus, ConnectorCheck, ConnectorSample, ConnectorSettings, TestOptions, TestResult,
};
use ou_wire::{storable_json, storable_text};
use serde::Serialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How long one request of a test may take: a person waits for it.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// What a test found (`SecurityConnectorTestReport`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestReport {
    /// The product.
    pub provider: String,
    /// The worst of its checks; those that were not asked do not count.
    pub status: CheckStatus,
    /// When it started.
    pub started_at: String,
    /// When it ended.
    pub completed_at: String,
    /// How long it took.
    pub duration_ms: u64,
    /// The checks, in order.
    pub checks: Vec<ConnectorCheck>,
    /// A verdict for whoever reads it.
    pub summary: String,
    /// What the installation said of itself.
    pub platform: PlatformStatus,
    /// What there is to import.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counts: Option<Value>,
    /// Some of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub samples: Option<Vec<ConnectorSample>>,
}

fn verdict(checks: &[ConnectorCheck]) -> CheckStatus {
    let any = |status| checks.iter().any(|check| check.status == status);
    if any(CheckStatus::Fail) {
        CheckStatus::Fail
    } else if any(CheckStatus::Warn) {
        CheckStatus::Warn
    } else {
        CheckStatus::Pass
    }
}

fn summary(title: &str, status: CheckStatus, checks: &[ConnectorCheck]) -> String {
    let named: Vec<&str> = checks
        .iter()
        .filter(|check| check.status == status)
        .map(|check| check.name.as_str())
        .collect();
    let (count, names) = (named.len(), named.join(", "));
    match status {
        CheckStatus::Fail => format!(
            "{count} check{} failed: {names}. Follow the remediation under each failed check.",
            if count == 1 { "" } else { "s" }
        ),
        CheckStatus::Warn => format!(
            "{title} is reachable and readable. {count} check{} attention: {names}.",
            if count == 1 { " needs" } else { "s need" }
        ),
        _ => format!("{title} is reachable, credentials are accepted, records can be read, and OneUptime's workers and scheduler are running."),
    }
}

impl SecurityConnections {
    /// Tests `settings` of the project. A saved connection's test also says how its schedule is
    /// doing, and is kept in its run history when `records_run`: one of settings it does not have
    /// would say what is not so there.
    pub async fn test(
        &self,
        project_id: Uuid,
        settings: &ConnectorSettings,
        connection: Option<&Connection>,
        records_run: bool,
    ) -> TestReport {
        let definition = settings.provider.definition();
        let title = definition.title;
        let started = Instant::now();
        let started_at = iso(now());
        let connection_id = connection.map(|connection| connection.id);
        let connector = self.connector_of(settings.provider, project_id, connection_id, true);
        let (mut checks, tested) = match connector.validate_settings(settings) {
            Ok(()) => {
                let options = TestOptions {
                    request_timeout: REQUEST_TIMEOUT,
                    skip_availability: false,
                };
                let message = format!(
                    "The {title} configuration and credentials are present and well formed."
                );
                let configured = ConnectorCheck::new(
                    "configuration",
                    "Configuration",
                    CheckStatus::Pass,
                    started,
                    message,
                );
                (
                    vec![configured],
                    connector.test_connection(settings, &options).await,
                )
            }
            Err(error) => {
                let refused = ConnectorCheck::new(
                    "configuration",
                    "Configuration",
                    CheckStatus::Fail,
                    started,
                    error.message(),
                )
                .with_remediation(
                    "Correct the highlighted setting and test again. Nothing was contacted.",
                );
                let skipped = ConnectorCheck::skipped(
                    "authentication",
                    format!("Check access to {title}"),
                    "Skipped because the configuration check failed.",
                );
                (vec![refused, skipped], TestResult::default())
            }
        };
        checks.extend(tested.checks);

        let saved_in = connection.map(|connection| connection.project_id);
        let platform = self.platform_status(definition, saved_in).await;
        // A product that sends its alerts has no poll to be late.
        let is_pushed = definition.alerts_are_pushed();
        checks.extend(
            platform_checks(&platform)
                .into_iter()
                .filter(|check| !is_pushed || check.key != "scheduler"),
        );
        if let Some(connection) = connection {
            checks.push(match definition.how_to_send_test_alert {
                Some(how) => alerts_received_check(connection.last_event_ingested_at, how),
                None => {
                    let pending_since = self.pending_since(connection.id).await;
                    schedule_check(connection, pending_since, now())
                }
            });
        }

        let status = verdict(&checks);
        let report = TestReport {
            provider: definition.provider.to_string(),
            status,
            started_at,
            completed_at: iso(now()),
            duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            summary: summary(title, status, &checks),
            checks,
            platform,
            counts: tested.counts,
            samples: tested.samples,
        };
        if let Some(connection) = connection.filter(|_| records_run) {
            self.record_test(connection, &report).await;
        }
        report
    }

    /// When the connection's oldest run still in flight was queued.
    async fn pending_since(&self, connection_id: Uuid) -> Option<chrono::DateTime<chrono::Utc>> {
        sqlx::query_scalar(
            r#"SELECT MIN("createdAt") FROM "SecurityEventConnectionRun"
               WHERE "securityEventConnectionId" = $1 AND "status" = ANY($2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(&ACTIVE_STATUSES[..])
        .fetch_one(&self.deps.pool)
        .await
        .map_err(|error| {
            tracing::error!(%connection_id, error = %error, "SecurityEventConnectionTester: the connection's runs could not be read");
        })
        .ok()
        .flatten()
    }

    /// Keeps the test in the connection's run history. One that cannot be kept is still answered.
    async fn record_test(&self, connection: &Connection, report: &TestReport) {
        let (status, error) = if report.status == CheckStatus::Fail {
            (RunStatus::Failed, report.summary.as_str())
        } else {
            (RunStatus::Success, "")
        };
        let written = sqlx::query(
            r#"INSERT INTO "SecurityEventConnectionRun" (
                   "_id", "version", "projectId", "securityEventConnectionId", "type", "status",
                   "startedAt", "completedAt", "request", "result", "error",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6::timestamptz, $7::timestamptz, $8, $9, $10,
                       'System', NOW(), NOW())"#,
        )
        .bind(Uuid::now_v7())
        .bind(connection.project_id)
        .bind(connection.id)
        .bind(RunType::Test.as_str())
        .bind(status.as_str())
        .bind(&report.started_at)
        .bind(&report.completed_at)
        .bind(json!({ "type": "test", "synchronous": true }))
        .bind(&*storable_json(&json!(report)))
        .bind(&*storable_text(error))
        .execute(&self.deps.pool)
        .await;
        if let Err(error) = written {
            tracing::error!(connection_id = %connection.id, error = %error, "SecurityEventConnectionTester: the test could not be kept in the run history");
        }
    }
}
