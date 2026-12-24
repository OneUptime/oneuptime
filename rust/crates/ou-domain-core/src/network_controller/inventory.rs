//! What Meraki says each network device is, filled in on the device (Node's
//! `NetworkControllerInventory`): the reading a device's page shows under its controller, and
//! what puts the device in its maker's filter.
//!
//! Only what changed is written, a reading that still says the same once an hour, so a fleet
//! read every five minutes does not write every device every time - but at once when the
//! person asked to refresh the device. A device Meraki no longer has loses the connection's
//! reading, when the whole list was read.

use super::matching::{
    controller_reading, find_candidates, match_controller_devices, to_serial_key, DeviceMatch,
    InventoryCandidate,
};
use super::meraki::ControllerDevice;
use super::topology::CONTROLLER_LINKS_KEY;
use crate::infra_jobs::discovered_inventory::{
    merge_discovered_details, DiscoveredDetailsPatch, WhenHeld,
};
use crate::infra_jobs::inventory_items::copy_refreshed_device;
use crate::network_manufacturer::refresh_manufacturer;
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The key of a controller's reading in a device's discovered details
/// (`DISCOVERED_DETAILS_CONTROLLER_KEY`).
pub const CONTROLLER_KEY: &str = "controller";

/// A reading that still says the same is written again after this
/// (`UNCHANGED_READING_REFRESH_MS`).
fn unchanged_reading_refresh() -> Duration {
    Duration::hours(1)
}

/// Which connection reads, and when.
#[derive(Debug, Clone, Copy)]
pub struct ReadBy<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
    /// What its readings call it.
    pub name: &'a str,
    /// When the read began.
    pub read_at: DateTime<Utc>,
}

/// What recording the devices did (`ControllerInventoryOutcome`).
#[derive(Debug, Clone, Default)]
pub struct InventoryOutcome<'a> {
    /// The controller's devices.
    pub device_count: usize,
    /// Those that are devices here.
    pub described_device_count: usize,
    /// The controller's device each device here is, by id.
    pub matches: HashMap<String, DeviceMatch<'a>>,
    /// The devices here that could be one of them.
    pub candidates: Vec<InventoryCandidate>,
}

/// The stored reading of `details` at `key`, when a controller made it.
pub fn stored_reading<'a>(
    details: Option<&'a Value>,
    key: &str,
) -> Option<(&'a Map<String, Value>, DateTime<Utc>)> {
    let reading = details?.get(key)?.as_object()?;
    if reading.get("provider").and_then(Value::as_str) != Some("meraki")
        || reading.get("readBy")?.get("type")?.as_str()? != "networkController"
    {
        return None;
    }
    let read_at = DateTime::parse_from_rfc3339(reading.get("readAt")?.as_str()?.trim()).ok()?;
    Some((reading, read_at.with_timezone(&Utc)))
}

/// Who made a stored reading.
pub fn reader_id(reading: &Map<String, Value>) -> &str {
    reading
        .get("readBy")
        .and_then(|reader| reader.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn reader_name(reading: &Map<String, Value>) -> &str {
    reading
        .get("readBy")
        .and_then(|reader| reader.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// `isSameReading`: the same box told the same by the same connection, whenever it was.
fn is_same_reading(stored: &Map<String, Value>, next: &Map<String, Value>) -> bool {
    stored.get("provider") == next.get("provider")
        && reader_id(stored) == reader_id(next)
        && reader_name(stored) == reader_name(next)
        && stored.get("values") == next.get("values")
}

/// What a read writes on the devices (`ControllerInventoryPlan`).
struct InventoryPlan {
    patches: Vec<DiscoveredDetailsPatch>,
    described: usize,
    /// The devices read again because somebody asked for it.
    refreshed: Vec<Uuid>,
}

/// `planControllerInventory`.
fn plan_inventory(
    read_by: ReadBy<'_>,
    is_device_list_complete: bool,
    matches: &HashMap<String, DeviceMatch<'_>>,
    candidates: &[InventoryCandidate],
) -> InventoryPlan {
    let connection_id = read_by.connection_id.to_string();
    let mut patches = Vec::new();
    let mut refreshed = Vec::new();
    let mut described: HashSet<String> = HashSet::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    for candidate in candidates.iter().filter(|candidate| !candidate.is_archived) {
        let Ok(device_id) = Uuid::parse_str(candidate.id.trim()) else {
            continue;
        };
        if !seen.insert(device_id) {
            continue;
        }
        let stored = stored_reading(candidate.discovered_details.as_ref(), CONTROLLER_KEY);
        let Some(matched) = matches.get(candidate.id.trim()) else {
            let is_ours = stored.is_some_and(|(reading, _)| reader_id(reading) == connection_id);
            if is_device_list_complete && is_ours {
                patches.push(DiscoveredDetailsPatch {
                    device_id,
                    set: Map::new(),
                    unset: vec![CONTROLLER_KEY.to_string()],
                });
            }
            continue;
        };
        described.insert(to_serial_key(&matched.device.serial));
        let Some(next) = controller_reading(
            matched.device,
            read_by.connection_id,
            read_by.name,
            read_by.read_at,
        ) else {
            continue;
        };
        // Asked since the stored reading, or at all when there is none (`isRefreshAskedSince`).
        let is_asked_since = candidate
            .refresh_requested_at
            .is_some_and(|asked_at| stored.is_none_or(|(_, stored_at)| asked_at > stored_at));
        let is_still_current = !is_asked_since
            && stored.is_some_and(|(reading, stored_at)| {
                next.as_object()
                    .is_some_and(|next| is_same_reading(reading, next))
                    && stored_at <= read_by.read_at
                    && read_by.read_at - stored_at < unchanged_reading_refresh()
            });
        if is_still_current {
            continue;
        }
        patches.push(DiscoveredDetailsPatch {
            device_id,
            set: Map::from_iter([(CONTROLLER_KEY.to_string(), next)]),
            unset: Vec::new(),
        });
        if is_asked_since {
            refreshed.push(device_id);
        }
    }
    InventoryPlan {
        patches,
        described: described.len(),
        refreshed,
    }
}

/// `NetworkControllerInventory.record`: the devices matched to the project's, and what Meraki
/// says of each written on it.
pub async fn record_inventory<'a>(
    pool: &PgPool,
    read_by: ReadBy<'_>,
    devices: &'a [ControllerDevice],
    is_device_list_complete: bool,
) -> Result<InventoryOutcome<'a>, sqlx::Error> {
    let candidates =
        find_candidates(pool, read_by.project_id, read_by.connection_id, devices).await?;
    let matches = match_controller_devices(devices, &candidates);
    let plan = plan_inventory(read_by, is_device_list_complete, &matches, &candidates);
    merge_discovered_details(pool, read_by.project_id, &plan.patches, WhenHeld::Wait).await?;
    for device_id in &plan.refreshed {
        copy_refreshed_device(pool, *device_id).await;
    }
    Ok(InventoryOutcome {
        device_count: devices.len(),
        described_device_count: plan.described,
        matches,
        candidates,
    })
}

/// `NetworkDeviceService.forgetControllerReadings`: takes what a deleted connection said of the
/// project's devices off them, and the links it read. A device can lose the maker it was
/// listed under with it, which is worked out again.
pub async fn forget_readings(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
) -> Result<(), sqlx::Error> {
    let connection_id = connection_id.to_string();
    let forgotten: Vec<Uuid> = sqlx::query_scalar(
        r#"UPDATE "NetworkDevice" SET "discoveredDetails" = "discoveredDetails" - $3::text
           WHERE "projectId" = $1 AND ("discoveredDetails" -> $3::text -> 'readBy' ->> 'id') = $2
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(&connection_id)
    .bind(CONTROLLER_KEY)
    .fetch_all(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "NetworkDevice" SET "discoveredDetails" = "discoveredDetails" - $3::text
           WHERE "projectId" = $1 AND ("discoveredDetails" -> $3::text -> 'readBy' ->> 'id') = $2"#,
    )
    .bind(project_id)
    .bind(&connection_id)
    .bind(CONTROLLER_LINKS_KEY)
    .execute(pool)
    .await?;
    // The readings are gone all the same, and each device's next write works its maker out.
    if let Err(error) = refresh_manufacturer(pool, &forgotten).await {
        tracing::error!(
            "The makers of {} network devices could not be worked out again after network controller connection {connection_id} was deleted: {error}",
            forgotten.len()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_controller::matching::MatchRule;
    use serde_json::json;

    #[test]
    fn plan_inventory_writes_new_skips_unchanged_refreshes_on_request_and_unsets_removed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let project_id = Uuid::new_v4();
        let conn_id = Uuid::new_v4();
        let now = Utc::now();
        let read_by = ReadBy {
            project_id,
            connection_id: conn_id,
            name: "HQ Meraki",
            read_at: now,
        };

        let dev_fresh_id = Uuid::new_v4();
        let dev_same_id = Uuid::new_v4();
        let dev_refresh_id = Uuid::new_v4();
        let dev_removed_id = Uuid::new_v4();

        let ctrl_fresh = ControllerDevice {
            serial: "Q2HP-0001".to_string(),
            name: "SW-1".to_string(),
            model: "MS225".to_string(),
            mac: "aa:bb:cc:dd:ee:01".to_string(),
            lan_ip: "10.0.0.1".to_string(),
            controller_network_id: "N_1".to_string(),
            network_name: "HQ".to_string(),
            firmware: "15.21".to_string(),
            product_type: "switch".to_string(),
            ..ControllerDevice::default()
        };
        let ctrl_same = ControllerDevice {
            serial: "Q2HP-0002".to_string(),
            name: "SW-2".to_string(),
            model: "MS225".to_string(),
            mac: "aa:bb:cc:dd:ee:02".to_string(),
            controller_network_id: "N_1".to_string(),
            network_name: "HQ".to_string(),
            product_type: "switch".to_string(),
            ..ControllerDevice::default()
        };
        let ctrl_refresh = ControllerDevice {
            serial: "Q2HP-0003".to_string(),
            name: "SW-3".to_string(),
            model: "MS225".to_string(),
            mac: "aa:bb:cc:dd:ee:03".to_string(),
            controller_network_id: "N_1".to_string(),
            network_name: "HQ".to_string(),
            product_type: "switch".to_string(),
            ..ControllerDevice::default()
        };

        let prev_same = controller_reading(
            &ctrl_same,
            conn_id,
            "HQ Meraki",
            now - Duration::minutes(10),
        )
        .ok_or("reading same")?;
        let prev_refresh = controller_reading(
            &ctrl_refresh,
            conn_id,
            "HQ Meraki",
            now - Duration::minutes(10),
        )
        .ok_or("reading refresh")?;
        let prev_removed = controller_reading(
            &ctrl_fresh,
            conn_id,
            "HQ Meraki",
            now - Duration::minutes(30),
        )
        .ok_or("reading removed")?;

        // stored_reading rejects wrong provider/type
        assert!(stored_reading(
            Some(&json!({"controller": {"provider": "other"}})),
            CONTROLLER_KEY
        )
        .is_none());
        let stored_val = json!({"controller": prev_same});
        let (rd, _) = stored_reading(Some(&stored_val), CONTROLLER_KEY).ok_or("stored")?;
        assert_eq!(reader_id(rd), conn_id.to_string());
        assert_eq!(reader_name(rd), "HQ Meraki");

        let candidates = vec![
            InventoryCandidate {
                id: dev_fresh_id.to_string(),
                ..InventoryCandidate::default()
            },
            InventoryCandidate {
                id: dev_same_id.to_string(),
                discovered_details: Some(json!({ CONTROLLER_KEY: prev_same })),
                ..InventoryCandidate::default()
            },
            InventoryCandidate {
                id: dev_refresh_id.to_string(),
                discovered_details: Some(json!({ CONTROLLER_KEY: prev_refresh })),
                refresh_requested_at: Some(now - Duration::minutes(1)),
                ..InventoryCandidate::default()
            },
            InventoryCandidate {
                id: dev_removed_id.to_string(),
                discovered_details: Some(json!({ CONTROLLER_KEY: prev_removed })),
                ..InventoryCandidate::default()
            },
            InventoryCandidate {
                id: "not-a-uuid".to_string(),
                ..InventoryCandidate::default()
            },
        ];
        let mut matches = HashMap::new();
        matches.insert(
            dev_fresh_id.to_string(),
            DeviceMatch {
                device: &ctrl_fresh,
                rule: MatchRule::SerialNumber,
            },
        );
        matches.insert(
            dev_same_id.to_string(),
            DeviceMatch {
                device: &ctrl_same,
                rule: MatchRule::SerialNumber,
            },
        );
        matches.insert(
            dev_refresh_id.to_string(),
            DeviceMatch {
                device: &ctrl_refresh,
                rule: MatchRule::SerialNumber,
            },
        );

        let plan = plan_inventory(read_by, true, &matches, &candidates);
        assert_eq!(plan.described, 3);
        // fresh written, same skipped, refresh written, removed unset -> 3 patches
        assert_eq!(plan.patches.len(), 3);
        assert_eq!(plan.refreshed, [dev_refresh_id]);
        assert!(plan
            .patches
            .iter()
            .any(|p| p.device_id == dev_fresh_id && p.set.contains_key(CONTROLLER_KEY)));
        assert!(!plan.patches.iter().any(|p| p.device_id == dev_same_id));
        assert!(plan
            .patches
            .iter()
            .any(|p| p.device_id == dev_refresh_id && p.set.contains_key(CONTROLLER_KEY)));
        assert!(plan
            .patches
            .iter()
            .any(|p| p.device_id == dev_removed_id && p.unset == vec![CONTROLLER_KEY.to_string()]));
        Ok(())
    }
}
