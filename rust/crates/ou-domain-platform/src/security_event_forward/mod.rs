//! Security events sent on to the SIEMs a project uses (`SecurityEvents:ForwardSecurityEvents`),
//! as Node's `SecurityEvent/Destinations/SecurityEventForwarder.ts` sends them: every minute, for
//! each destination, the events that ARRIVED since the last run, in the order they arrived - the
//! detections, or all of them when the destination asks - each once, as that SIEM takes them
//! ([`siems`]).
//!
//! Events are read a window at a time (five minutes), half a minute behind the clock so a
//! window's last events have landed, a thousand at a time. A SIEM that stops taking them, or
//! refuses every one, stops the run where it stopped, and says why on the destination; the next
//! goes on from the first event it did not take. One it refuses while it takes others is said on
//! the destination and sent again. A destination that fell more than a day behind starts again
//! from there, and says what it was not sent. What arrived while it was turned off is not for it.
//! What OneUptime read from a SIEM is never sent back to it, and the setup test's events to none.

mod arrivals;
pub mod catalog;
pub mod destination_test;
mod not_sent;
mod run;
pub mod send;
pub mod siems;
pub(crate) mod turned_off;

use crate::security_arrivals::read_storing;
use crate::security_data_arrivals::{Pipeline, SECURITY_EVENTS};
use crate::security_project_turns::Turn;
use chrono::Utc;
use ou_crypto::read_stored_value;
use ou_db_ch::ClickHouseClient;
use ou_runtime::job_failures::one_failed;
/// The product the setup test's events name.
pub use ou_telemetry::security_event_rows::SETUP_TEST_PRODUCT_NAME;
use ou_workers::ExecutorDeps;
use run::{forward_destination, Destination};
use send::DestinationTransport;
use serde_json::{Map, Value};
use siems::{DestinationSettings, Siem, UNKNOWN_PROVIDER_MESSAGE};
use sqlx::Row;
use tokio::time::Instant;
use turned_off::TurnedOff;
use uuid::Uuid;

/// What one sweep did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ForwardSummary {
    /// Destinations that had a turn.
    pub destinations: u64,
    /// Those that failed, with why on the destination.
    pub failed: u64,
    /// Events SIEMs took.
    pub sent: u64,
    /// Events SIEMs refused.
    pub rejected: u64,
}

/// A JSON object, or the text of one, as a column holds it.
fn object_of(value: Option<Value>) -> Map<String, Value> {
    match value {
        Some(Value::Object(object)) => object,
        Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or_default(),
        _ => Map::new(),
    }
}

/// A destination's settings from its row: the configuration, and the credentials decrypted
/// (`SecurityEventDestinationService.getSettings`).
pub fn settings_of_row(
    deps: &ExecutorDeps,
    row: &sqlx::postgres::PgRow,
) -> Result<DestinationSettings, String> {
    let provider: Option<String> = row.try_get("provider").ok().flatten();
    let siem = provider
        .as_deref()
        .and_then(Siem::parse)
        .ok_or_else(|| UNKNOWN_PROVIDER_MESSAGE.to_string())?;
    let stored: Option<String> = row.try_get("secrets").ok().flatten();
    let secrets = match stored.filter(|text| !text.is_empty()) {
        None => Map::new(),
        Some(text) => {
            let previous = deps.env.previous_encryption_secret();
            let plain =
                read_stored_value(&text, deps.service.encryption_secret(), previous.as_deref())
                    .ok_or_else(|| {
                        "The destination's credentials could not be read. Enter them again."
                            .to_string()
                    })?;
            serde_json::from_str(&plain).map_err(|_| {
                "The destination's credentials could not be read. Enter them again.".to_string()
            })?
        }
    };
    Ok(DestinationSettings {
        siem,
        config: object_of(row.try_get("config").ok().flatten()),
        secrets,
    })
}

/// The projects that send their security events to a SIEM.
const PIPELINE: Pipeline = Pipeline {
    name: "SecurityEventForwarder",
    turned_on: r#"SELECT "projectId", '', "cursor", "lastAttemptAt"
        FROM "SecurityEventDestination"
        WHERE "isEnabled" = true AND "deletedAt" IS NULL
        ORDER BY "lastAttemptAt" ASC NULLS FIRST, "_id" ASC"#,
    table_of: |_| Some(SECURITY_EVENTS),
};

/// Sends each enabled destination the events that arrived since its last run, for every project
/// that got any, until the budget runs out.
///
/// # Errors
///
/// When the projects cannot be read, or ClickHouse is not reachable.
pub async fn forward_security_events(
    deps: &ExecutorDeps,
    transport: &dyn DestinationTransport,
    budget: std::time::Duration,
) -> Result<ForwardSummary, String> {
    let clickhouse = deps
        .clickhouse
        .as_ref()
        .ok_or("ClickHouse is not reachable; no security event can be sent.")?;
    let turns = PIPELINE
        .run_round(deps, budget, |project_id, until| {
            forward_project(deps, clickhouse, transport, project_id, until)
        })
        .await?;
    let mut all = ForwardSummary::default();
    for one in turns {
        all.destinations += one.destinations;
        all.failed += one.failed;
        all.sent += one.sent;
        all.rejected += one.rejected;
    }
    Ok(all)
}

/// One project's turn, until `until`: a run of each of its enabled destinations, the longest
/// untried first (`forwardProject`).
async fn forward_project(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    transport: &dyn DestinationTransport,
    project_id: Uuid,
    until: Instant,
) -> Turn<ForwardSummary> {
    let mut turn = Turn::<ForwardSummary>::default();
    let done = &mut turn.done;
    let read = sqlx::query(
        r#"SELECT "_id", "name", "provider", "config", "secrets", "sendScope", "cursor",
                  "lastSendResult"
           FROM "SecurityEventDestination"
           WHERE "projectId" = $1 AND "isEnabled" = true AND "deletedAt" IS NULL
           ORDER BY "lastAttemptAt" ASC NULLS FIRST, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await;
    let rows = match read {
        Ok(rows) => rows,
        Err(error) => {
            done.failed += 1;
            tracing::error!(%project_id, %error, "SecurityEventForwarder: the project's destinations could not be read");
            one_failed("projects", &error);
            return turn;
        }
    };
    for row in &rows {
        if done.destinations > 0 && Instant::now() >= until {
            turn.has_more = true;
            break;
        }
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        done.destinations += 1;
        let name: Option<String> = row.try_get("name").ok().flatten();
        let scope: Option<String> = row.try_get("sendScope").ok().flatten();
        let mut last_send_result = object_of(row.try_get("lastSendResult").ok().flatten());
        let destination = Destination {
            id,
            project_id,
            name: name.unwrap_or_default(),
            settings: settings_of_row(deps, row),
            findings_only: scope.as_deref() != Some("all-events"),
            cursor: row.try_get("cursor").ok().flatten(),
            turned_off: TurnedOff::take(&mut last_send_result),
            last_send_result,
        };
        let now = Utc::now();
        let storing = match read_storing(&deps.pool).await {
            Ok(storing) => storing,
            Err(error) => {
                done.failed += 1;
                tracing::error!(%project_id, error, "SecurityEventForwarder: the project's destinations wait for the next turn");
                one_failed("projects", &error);
                return turn;
            }
        };
        let run = forward_destination(
            deps,
            clickhouse,
            transport,
            &destination,
            until,
            now,
            storing,
        )
        .await;
        done.sent += run.sent;
        done.rejected += run.refused;
        done.failed += u64::from(run.is_failing);
        turn.has_more |= run.is_out_of_time;
    }
    turn
}
