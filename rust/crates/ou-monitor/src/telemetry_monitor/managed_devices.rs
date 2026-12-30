//! What it says when a monitor of managed devices reads not one of them. Each read of a connection
//! to a device manager records the devices in service, and on the connection's own reading whether
//! those are all of them: the devices that the monitor read before have then left, or are hosts
//! that telemetry reports. A connection that is not read records neither, and nobody knows how its
//! devices are.

use super::attribute_filters::values_asked_for;
use super::TelemetryMonitorEvaluator;
use crate::evaluator::EvaluationError;
use crate::infra_scoping::{ch_quote, ch_ts};
use chrono::{DateTime, Utc};
use ou_model_hooks::managed_devices::{
    CONNECTION_ID, CONNECTION_READ_AGE, PROVIDER, READ_EVERY_DEVICE,
};
use serde_json::{Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// The filters on attributes of a query.
type Filters<'a> = Option<&'a Map<String, Value>>;

/// The values that the queries ask an attribute to be one of; `None` when one takes others too.
fn asked_for(queries: &[Filters<'_>], attribute: &str) -> Option<Vec<String>> {
    let mut asked = Vec::new();
    for filters in queries {
        asked.extend(values_asked_for(*filters, attribute)?);
    }
    Some(asked)
}

impl TelemetryMonitorEvaluator {
    /// Whether every connection of whose devices `queries` read was read between `start` and `end`,
    /// each device in service included. When that cannot be told, it was not.
    pub(super) async fn every_managed_device_was_read(
        &self,
        project_id: Uuid,
        queries: &[Filters<'_>],
        window: (DateTime<Utc>, DateTime<Utc>),
    ) -> bool {
        let was_read = self.was_every_device_read(project_id, queries, window);
        was_read.await.unwrap_or_else(|error| {
            tracing::warn!(
                project = %project_id,
                %error,
                "could not read whether the devices of a monitor's connections were read; what is open of them stays open"
            );
            false
        })
    }

    async fn was_every_device_read(
        &self,
        project_id: Uuid,
        queries: &[Filters<'_>],
        (start, end): (DateTime<Utc>, DateTime<Utc>),
    ) -> Result<bool, EvaluationError> {
        let sql = format!(
            "SELECT DISTINCT attributes[{}] AS connection FROM MetricItemV3 \
             WHERE projectId = {} AND name = {} AND time >= {} AND time < {} \
               AND attributes[{}] = 'true'",
            ch_quote(CONNECTION_ID),
            ch_quote(&project_id.to_string()),
            ch_quote(CONNECTION_READ_AGE),
            ch_ts(start),
            ch_ts(end),
            ch_quote(READ_EVERY_DEVICE),
        );
        let rows = self.query_rows(&sql).await?;
        let read: HashSet<&str> = rows
            .iter()
            .filter_map(|row| row.get("connection")?.as_str())
            .collect();
        if read.is_empty() {
            return Ok(false);
        }
        let connections: Vec<(String, bool)> = sqlx::query_as(
            r#"SELECT connection."_id"::text,
                      EXISTS (SELECT 1 FROM "ManagedDevice" AS device
                              WHERE device."connectionId" = connection."_id"
                                AND device."deletedAt" IS NULL)
               FROM "DeviceManagementConnection" AS connection
               WHERE connection."projectId" = $1 AND connection."deletedAt" IS NULL
                 AND ($2::text[] IS NULL OR connection."_id"::text = ANY($2))
                 AND ($3::text[] IS NULL OR connection."provider" = ANY($3))"#,
        )
        .bind(project_id)
        .bind(asked_for(queries, CONNECTION_ID))
        .bind(asked_for(queries, PROVIDER))
        .fetch_all(self.pool())
        .await?;
        let was_read = |connection: &(String, bool)| read.contains(connection.0.as_str());
        // One that never had a device has none that is missed.
        Ok(connections.iter().any(was_read)
            && connections
                .iter()
                .all(|connection| !connection.1 || was_read(connection)))
    }
}
