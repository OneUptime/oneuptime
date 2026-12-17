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
use crate::infra_jobs::discovered_inventory::{
    merge_discovered_details, DiscoveredDetailsPatch, WhenHeld,
};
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
pub fn reader_id<'a>(reading: &'a Map<String, Value>) -> &'a str {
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
        let is_still_current = stored.is_some_and(|(reading, stored_at)| {
            next.as_object()
                .is_some_and(|next| is_same_reading(reading, next))
                && stored_at <= read_by.read_at
                && read_by.read_at - stored_at < unchanged_reading_refresh()
                && candidate
                    .refresh_requested_at
                    .is_none_or(|asked_at| asked_at <= stored_at)
        });
        if !is_still_current {
            patches.push(DiscoveredDetailsPatch {
                device_id,
                set: Map::from_iter([(CONTROLLER_KEY.to_string(), next)]),
                unset: Vec::new(),
            });
        }
    }
    InventoryPlan {
        patches,
        described: described.len(),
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
    Ok(InventoryOutcome {
        device_count: devices.len(),
        described_device_count: plan.described,
        matches,
        candidates,
    })
}
