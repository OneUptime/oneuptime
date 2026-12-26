//! Refresh: a network device read again now (Node's `NetworkDeviceRefreshRunner`).
//!
//! Its probe takes it first, and the controller connection that describes it is read at once.
//! The device keeps when it was asked for: both compare that with their last reading. An ask
//! within a minute of one that is not answered yet is that one.

use super::*;
use crate::network_controller::inventory::{reader_id, stored_reading, CONTROLLER_KEY};
use crate::network_controller_device_add::enqueue_read;
use crate::network_site_rollup::is_monitor_backed;
use chrono::Duration;

/// Why a device cannot be read again now, word for word as `NetworkDeviceRefresh.ts` has it.
const MONITOR_BACKED: &str = "This device is checked by its monitor, so nothing polls it: there is nothing to read again. Its details come from discovery scans of its address.";
const NO_PROBE: &str = "No probe polls this device yet. Pick the probe that reaches it in the device's Settings, then refresh it.";
const POLLING_OFF: &str =
    "Polling is turned off for this device. Turn it on in the device's Settings to read it again.";
const CONTROLLER_OFF: &str = "The Meraki connection that reads this device is turned off. Turn it on at the foot of the network's Traffic page, then refresh the device.";
const CONTROLLER_NOT_ASKED: &str = "The Meraki dashboard could not be asked to read this device again just now. Try again in a minute.";

/// An ask this long after one that is not answered yet is that one
/// (`NETWORK_DEVICE_REFRESH_PENDING_MS`).
const PENDING_SECONDS: i64 = 60;

/// Asks who reads the device to read it again, and says who does.
pub(super) async fn refresh(
    pool: &PgPool,
    project_id: Uuid,
    device_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Value, DomainError> {
    let failed = |error: sqlx::Error| {
        DomainError::Internal(format!("A network device could not be refreshed: {error}"))
    };
    let device = sqlx::query(
        r#"SELECT nd."monitoringMethod", nd."isPollingEnabled", nd."probeId", nd."hostname",
                  nd."discoveredDetails", nd."refreshRequestedAt", nd."lastPolledAt",
                  p."name" AS "probeName"
           FROM "NetworkDevice" nd
           LEFT JOIN "Probe" p ON p."_id" = nd."probeId" AND p."deletedAt" IS NULL
           WHERE nd."_id" = $1 AND nd."projectId" = $2 AND nd."deletedAt" IS NULL"#,
    )
    .bind(device_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?
    .ok_or_else(|| DomainError::NotFound("This network device does not exist.".to_string()))?;
    let method: Option<String> = device.try_get("monitoringMethod").map_err(failed)?;
    let is_polling_on: bool = device.try_get("isPollingEnabled").map_err(failed)?;
    let probe: Option<Uuid> = device.try_get("probeId").map_err(failed)?;
    let hostname: String = device.try_get("hostname").map_err(failed)?;
    let details: Option<Value> = device.try_get("discoveredDetails").map_err(failed)?;

    let is_monitor_backed = is_monitor_backed(method.as_deref());
    let is_probe_polled =
        probe.is_some() && !hostname.trim().is_empty() && is_polling_on && !is_monitor_backed;
    // The connection that describes it, when it is still this project's and turned on.
    let described_by = stored_reading(details.as_ref(), CONTROLLER_KEY).map(|(reading, _)| reading);
    let connection: Option<(Uuid, String)> =
        match described_by.and_then(|reading| Uuid::parse_str(reader_id(reading)).ok()) {
            Some(id) => sqlx::query_as(
                r#"SELECT "_id", "name" FROM "NetworkControllerConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "isEnabled" = TRUE
                     AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(failed)?,
            None => None,
        };
    if !is_probe_polled && connection.is_none() {
        let reason = if described_by.is_some() {
            CONTROLLER_OFF
        } else if is_monitor_backed {
            MONITOR_BACKED
        } else if !is_polling_on {
            POLLING_OFF
        } else {
            NO_PROBE
        };
        return Err(DomainError::BadData(reason.to_string()));
    }

    let probe_name: Option<String> = device.try_get("probeName").map_err(failed)?;
    let answer = |asked_at: DateTime<Utc>, was_asked: bool, controller: Option<&str>| {
        let mut answer = json!({
            "requestedAt": asked_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            "isProbeReading": is_probe_polled,
            "isControllerReading": controller.is_some(),
            "wasAlreadyRequested": was_asked,
        });
        if let Some(name) = probe_name.as_deref().filter(|_| is_probe_polled) {
            answer["probeName"] = json!(name);
        }
        if let Some(name) = controller {
            answer["controllerName"] = json!(name);
        }
        answer
    };
    let controller_name = connection.as_ref().map(|(_, name)| name.as_str());
    let asked_before: Option<DateTime<Utc>> =
        device.try_get("refreshRequestedAt").map_err(failed)?;
    let polled_at: Option<DateTime<Utc>> = device.try_get("lastPolledAt").map_err(failed)?;
    if let Some(asked_at) = asked_before.filter(|asked_at| is_pending(*asked_at, polled_at, now)) {
        return Ok(answer(asked_at, true, controller_name));
    }

    sqlx::query(
        r#"UPDATE "NetworkDevice"
           SET "refreshRequestedAt" = $2,
               "nextPollAt" = CASE WHEN $3 THEN to_timestamp(0) ELSE "nextPollAt" END
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(device_id)
    .bind(now)
    .bind(is_probe_polled)
    .execute(pool)
    .await
    .map_err(failed)?;
    let mut controller_reading = None;
    if let Some((connection_id, name)) = &connection {
        match enqueue_read(pool, *connection_id, project_id).await {
            Ok(()) => controller_reading = Some(name.as_str()),
            Err(error) => tracing::error!(
                "Network device {device_id}: a read of its network controller connection could not be queued: {error}"
            ),
        }
    }
    if !is_probe_polled && controller_reading.is_none() {
        return Err(DomainError::BadData(CONTROLLER_NOT_ASKED.to_string()));
    }
    Ok(answer(now, false, controller_reading))
}

/// Whether an ask is so recent, and not answered yet, that a new one is the same
/// (`isNetworkDeviceRefreshPending`).
fn is_pending(
    asked_at: DateTime<Utc>,
    polled_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    let age = now - asked_at;
    age >= Duration::zero()
        && age < Duration::seconds(PENDING_SECONDS)
        && polled_at.is_none_or(|polled_at| polled_at < asked_at)
}
