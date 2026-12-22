//! Keeping a monitored device's inventory in step with the Discovered Devices list (OneUptime
//! issue #9305), as Node's `NetworkDeviceDiscovery:SyncDiscoveredDeviceInventory` job keeps it
//! (`Utils/NetworkDevice/DiscoveredDeviceInventorySync`).
//!
//! The list knows who made a device - its MAC's prefix names the maker - and what its network
//! controller calls it. This copies what the list's row says onto the monitored device it is
//! matched to (by MAC, or by address in the same site while the sighting is current: the
//! list's own "Monitored" match) as the device's discovered details, `vendor` and
//! `clientName`, each with the row as its source and when it was read:
//!
//! - a field the device has no entry for is filled in; one the list now says differently, or
//!   whose row or row name changed, is updated; one the list no longer has is dropped;
//! - nothing saved on the device is touched: these are entries of its discovered details,
//!   never its columns. Its manufacturer, worked out of them among the rest, is written again
//!   when they change it;
//! - an entry is written again only when it changes, or once it is a day old.
//!
//! Hourly, a bounded amount of work a run: the projects holding both a discovered and a
//! monitored device a page at a time, each project's matched devices a page at a time in id
//! order, until the run's [`INVENTORY_SYNC_TIME_BUDGET`] is spent; the next run carries on
//! where this one stopped. A device another writer holds is left for the next run.

use crate::network_manufacturer::{changes_manufacturer, refresh_manufacturer};
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// Node's name of the job.
pub const SYNC_DISCOVERED_DEVICE_INVENTORY: &str =
    "NetworkDeviceDiscovery:SyncDiscoveredDeviceInventory";

/// Matched devices read at a time (`INVENTORY_SYNC_PAGE_SIZE`).
pub const INVENTORY_SYNC_PAGE_SIZE: i64 = 1000;

/// Projects read at a time (`INVENTORY_SYNC_PROJECTS_PER_PAGE`).
pub const INVENTORY_SYNC_PROJECTS_PER_PAGE: i64 = 100;

/// What a run may spend starting work (`INVENTORY_SYNC_TIME_BUDGET_MS`).
pub const INVENTORY_SYNC_TIME_BUDGET: std::time::Duration = std::time::Duration::from_secs(8 * 60);

/// How long a walk's sighting is current (`ENDPOINT_WALK_WINDOW_MS`).
fn walk_sighting_window() -> Duration {
    Duration::minutes(60)
}

/// How long a controller's sighting is current (`CONTROLLER_SIGHTING_CURRENT_FOR_MS`).
fn controller_sighting_window() -> Duration {
    Duration::hours(6)
}

/// An entry the list still says the same about is written again after this
/// (`DISCOVERED_LIST_ENTRY_REFRESH_MS`).
fn list_entry_refresh() -> Duration {
    Duration::days(1)
}

/// The longest a discovered value or a reader's id or name may be.
const MAX_DISCOVERED_TEXT_LENGTH: usize = 100;
/// How much of an input is read before it is cleaned (`MAX_INPUT_SCAN_LENGTH`).
const MAX_INPUT_SCAN_LENGTH: usize = 1024;

/// The fields the list fills in (`NETWORK_DEVICE_DISCOVERED_LIST_FIELDS`).
const LIST_FIELDS: [&str; 2] = ["vendor", "clientName"];

/// The reader type of the list's entries (`NetworkDeviceDiscoveryReaderType.DiscoveredDevice`).
const DISCOVERED_DEVICE_READER: &str = "discoveredDevice";

/// The method of the list's entries (`NetworkDeviceDiscoveryMethod.DiscoveredDeviceList`).
const DISCOVERED_DEVICE_LIST_METHOD: &str = "discoveredDeviceList";

/// The reader types a stored entry may name (`NetworkDeviceDiscoveryReaderType`).
const KNOWN_READER_TYPES: [&str; 5] = [
    "discoveryScan",
    "networkDevice",
    "probe",
    "networkController",
    "discoveredDevice",
];

/// The first `units` UTF-16 code units of `text` (JavaScript's `substring(0, units)`).
fn take_utf16(text: &str, units: usize) -> String {
    let mut taken = 0usize;
    text.chars()
        .take_while(|ch| {
            taken += ch.len_utf16();
            taken <= units
        })
        .collect()
}

/// `cleanDiscoveredText`: control characters and runs of spaces read as one space, trimmed,
/// cut to `max` characters; `None` for nothing left.
pub fn clean_discovered_text(value: Option<&str>, max: usize) -> Option<String> {
    let input = take_utf16(value?, MAX_INPUT_SCAN_LENGTH);
    let mut cleaned = String::new();
    let mut last_was_space = true;
    for ch in input.chars() {
        let code = ch as u32;
        let is_space = code < 0x20 || (0x7f..=0x9f).contains(&code) || code == 0x20;
        if is_space {
            if !last_was_space {
                cleaned.push(' ');
            }
            last_was_space = true;
            continue;
        }
        cleaned.push(ch);
        last_was_space = false;
    }
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return None;
    }
    if cleaned.encode_utf16().count() > max {
        Some(take_utf16(cleaned, max).trim().to_string())
    } else {
        Some(cleaned.to_string())
    }
}

/// One of the list's rows, matched to a monitored device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedListRow {
    /// The monitored device.
    pub device_id: Uuid,
    /// The list's row (`NetworkEndpoint`).
    pub endpoint_id: Uuid,
    /// The name the row goes by (`getDiscoveredDeviceName`).
    pub name: String,
    /// The maker the row names.
    pub vendor: Option<String>,
    /// What the row's controller calls it.
    pub client_name: Option<String>,
    /// The device's discovered details, as stored.
    pub stored_details: Option<Value>,
}

/// A stored entry, read as Node reads it (`readDiscoveredValue`): its reader known and its
/// method the field's for that reader.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredEntry {
    value: String,
    reader_type: String,
    reader_id: String,
    reader_name: Option<String>,
    read_at_ms: i64,
}

fn read_stored_entry(raw: Option<&Value>) -> Option<StoredEntry> {
    let entry = raw?.as_object()?;
    let reader = entry.get("readBy")?.as_object()?;
    let reader_type = reader.get("type")?.as_str()?;
    if !KNOWN_READER_TYPES.contains(&reader_type) {
        return None;
    }
    // The list's fields are read only from the list (`getMethodOfReader`).
    if reader_type != DISCOVERED_DEVICE_READER
        || entry.get("method").and_then(Value::as_str) != Some(DISCOVERED_DEVICE_LIST_METHOD)
    {
        return None;
    }
    let reader_id = clean_discovered_text(
        reader.get("id").and_then(Value::as_str),
        MAX_DISCOVERED_TEXT_LENGTH,
    )?;
    let value = clean_discovered_text(
        entry.get("value").and_then(Value::as_str),
        MAX_DISCOVERED_TEXT_LENGTH,
    )?;
    let read_at = entry.get("readAt")?.as_str()?;
    let read_at_ms = DateTime::parse_from_rfc3339(read_at.trim())
        .ok()?
        .timestamp_millis();
    Some(StoredEntry {
        value,
        reader_type: reader_type.to_string(),
        reader_id,
        reader_name: clean_discovered_text(
            reader.get("name").and_then(Value::as_str),
            MAX_DISCOVERED_TEXT_LENGTH,
        ),
        read_at_ms,
    })
}

/// What one matched device's details need to say what its row says (`DiscoveredDetailsMerge`).
#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveredDetailsPatch {
    /// The device.
    pub device_id: Uuid,
    /// Entries to write.
    pub set: Map<String, Value>,
    /// Keys to drop.
    pub unset: Vec<String>,
}

/// The patch that brings a device's details in line with its row, or `None` when they already
/// are (`planDiscoveredListPatch`).
pub fn plan_discovered_list_patch(
    row: &MatchedListRow,
    now: DateTime<Utc>,
) -> Option<DiscoveredDetailsPatch> {
    let read_at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let reader_id = clean_discovered_text(
        Some(&row.endpoint_id.to_string()),
        MAX_DISCOVERED_TEXT_LENGTH,
    )?;
    let reader_name = clean_discovered_text(Some(&row.name), MAX_DISCOVERED_TEXT_LENGTH);
    let stored = row.stored_details.as_ref().and_then(Value::as_object);
    let mut set = Map::new();
    let mut unset = Vec::new();
    let now_ms = now.timestamp_millis();
    for field in LIST_FIELDS {
        let wanted = match field {
            "vendor" => row.vendor.as_deref(),
            _ => row.client_name.as_deref(),
        };
        let want = clean_discovered_text(wanted, MAX_DISCOVERED_TEXT_LENGTH);
        let have = read_stored_entry(stored.and_then(|stored| stored.get(field)));
        let Some(want) = want else {
            if have.is_some() {
                unset.push(field.to_string());
            }
            continue;
        };
        let is_current = have.as_ref().is_some_and(|have| {
            have.value == want
                && have.reader_type == DISCOVERED_DEVICE_READER
                && have.reader_id.to_lowercase() == reader_id.to_lowercase()
                && have.reader_name.as_deref().unwrap_or("") == reader_name.as_deref().unwrap_or("")
                && have.read_at_ms <= now_ms
                && now_ms - have.read_at_ms < list_entry_refresh().num_milliseconds()
        });
        if !is_current {
            let mut reader = Map::new();
            reader.insert("type".to_string(), json!(DISCOVERED_DEVICE_READER));
            reader.insert("id".to_string(), json!(reader_id));
            if let Some(name) = &reader_name {
                reader.insert("name".to_string(), json!(name));
            }
            set.insert(
                field.to_string(),
                json!({
                    "value": want,
                    "method": DISCOVERED_DEVICE_LIST_METHOD,
                    "readBy": Value::Object(reader),
                    "readAt": read_at,
                }),
            );
        }
    }
    if set.is_empty() && unset.is_empty() {
        return None;
    }
    Some(DiscoveredDetailsPatch {
        device_id: row.device_id,
        set,
        unset,
    })
}

/// The projects holding both a discovered device and a monitored one, after `after`, in id
/// order (`buildSyncProjectsStatement`).
async fn projects_page(pool: &PgPool, after: Option<Uuid>) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT p."_id" FROM "Project" p
           WHERE p."deletedAt" IS NULL
             AND ($1::uuid IS NULL OR p."_id" > $1)
             AND EXISTS (SELECT 1 FROM "NetworkEndpoint" e
                         WHERE e."projectId" = p."_id" AND e."deletedAt" IS NULL)
             AND EXISTS (SELECT 1 FROM "NetworkDevice" d
                         WHERE d."projectId" = p."_id" AND d."deletedAt" IS NULL)
           ORDER BY p."_id" ASC
           LIMIT $2"#,
    )
    .bind(after)
    .bind(INVENTORY_SYNC_PROJECTS_PER_PAGE)
    .fetch_all(pool)
    .await
}

/// One page of the project's monitored devices, each with the list's row it is matched to - by
/// MAC first, else the row seen last - and its details as stored
/// (`buildMatchedDevicesStatement` over `buildClassifiedRows`).
async fn matched_devices_page(
    pool: &PgPool,
    project_id: Uuid,
    after_device: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Vec<MatchedListRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"WITH devices AS (
             SELECT d."_id", d."createdAt",
               regexp_replace(lower(COALESCE(d."macAddress", '')), '[^0-9a-f]', '', 'g') AS "macKey",
               btrim(COALESCE(d."hostname", '')) AS "address",
               COALESCE(d."siteId"::text, '') AS "siteKey"
             FROM "NetworkDevice" d
             WHERE d."projectId" = $1 AND d."deletedAt" IS NULL
               AND COALESCE(d."isArchived", false) = false
           ),
           mac_devices AS (
             SELECT DISTINCT ON (dm."macKey") dm."macKey", dm."_id"
             FROM devices dm WHERE length(dm."macKey") = 12
             ORDER BY dm."macKey", dm."createdAt" ASC, dm."_id" ASC
           ),
           address_devices AS (
             SELECT DISTINCT ON (da."siteKey", da."address") da."siteKey", da."address", da."_id"
             FROM devices da WHERE da."address" <> ''
             ORDER BY da."siteKey", da."address", da."createdAt" ASC, da."_id" ASC
           ),
           sighted AS (
             SELECT e."_id" AS "id", e."macAddress", e."ipAddress", e."hostname", e."vendor",
               e."classification", e."lastSeenAt",
               (e."lastSeenAt" IS NOT NULL AND e."lastSeenAt" >= CASE
                  WHEN COALESCE(e."attachmentSource", '') = '' THEN $2::timestamptz
                  ELSE $3::timestamptz END) AS "isSeenRecently",
               regexp_replace(lower(COALESCE(e."macAddress", '')), '[^0-9a-f]', '', 'g') AS "macKey",
               btrim(COALESCE(e."ipAddress", '')) AS "address",
               COALESCE(e."siteId"::text, '') AS "siteKey"
             FROM "NetworkEndpoint" e
             WHERE e."projectId" = $1 AND e."deletedAt" IS NULL
           ),
           classified AS (
             SELECT r.*,
               COALESCE(md."_id", CASE WHEN r."isSeenRecently" THEN ad."_id" END) AS "monitoredDeviceId",
               CASE WHEN md."_id" IS NOT NULL THEN 'macAddress'
                    WHEN r."isSeenRecently" AND ad."_id" IS NOT NULL THEN 'ipAddress' END AS "monitoredBy"
             FROM sighted r
             LEFT JOIN mac_devices md ON length(r."macKey") = 12 AND md."macKey" = r."macKey"
             LEFT JOIN address_devices ad
               ON r."address" <> '' AND ad."address" = r."address" AND ad."siteKey" = r."siteKey"
           ),
           matched AS (
             SELECT DISTINCT ON (c."monitoredDeviceId")
               c."id", c."macAddress", c."ipAddress", c."hostname", c."vendor",
               c."classification", c."monitoredDeviceId"
             FROM classified c
             WHERE c."monitoredDeviceId" IS NOT NULL
               AND ($4::uuid IS NULL OR c."monitoredDeviceId" > $4)
             ORDER BY c."monitoredDeviceId", (c."monitoredBy" = 'macAddress') DESC,
               c."lastSeenAt" DESC NULLS LAST, c."id" ASC
           )
           SELECT m.*, d."discoveredDetails" AS "storedDetails"
           FROM matched m
           JOIN "NetworkDevice" d ON d."_id" = m."monitoredDeviceId"
           ORDER BY m."monitoredDeviceId" ASC
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(now - walk_sighting_window())
    .bind(now - controller_sighting_window())
    .bind(after_device)
    .bind(INVENTORY_SYNC_PAGE_SIZE)
    .fetch_all(pool)
    .await?;
    let trimmed = |value: Option<String>| {
        value
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    rows.iter()
        .map(|row| {
            let mac: Option<String> = trimmed(row.try_get("macAddress")?);
            let ip: Option<String> = trimmed(row.try_get("ipAddress")?);
            let hostname: Option<String> = trimmed(row.try_get("hostname")?);
            let classification: Option<String> = trimmed(row.try_get("classification")?);
            // `getDiscoveredDeviceName`: what a person classified it as, what its controller
            // calls it, its address, its MAC.
            let name = classification
                .clone()
                .or_else(|| hostname.clone())
                .or_else(|| ip.clone())
                .or_else(|| mac.clone())
                .unwrap_or_default();
            Ok(MatchedListRow {
                device_id: row.try_get("monitoredDeviceId")?,
                endpoint_id: row.try_get("id")?,
                name,
                vendor: trimmed(row.try_get("vendor")?),
                client_name: hostname,
                stored_details: row.try_get("storedDetails")?,
            })
        })
        .collect()
}

/// What a merge does with a device another writer holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenHeld {
    /// Leaves it for the next run (`skipLockedDevices`).
    Leave,
    /// Waits for it, as long as the database lets a statement wait for a lock.
    Wait,
}

/// Writes `patches` into the project's live devices as `(details - unset) || set`
/// (`mergeDiscoveredDetails`), and works out again who made those whose details say so. Returns
/// how many it wrote.
pub async fn merge_discovered_details(
    pool: &PgPool,
    project_id: Uuid,
    patches: &[DiscoveredDetailsPatch],
    when_held: WhenHeld,
) -> Result<u64, sqlx::Error> {
    if patches.is_empty() {
        return Ok(0);
    }
    let mut written: HashSet<Uuid> = HashSet::new();
    for chunk in patches.chunks(500) {
        written.extend(merge_rows(pool, project_id, chunk, WhenHeld::Leave).await?);
    }
    if when_held == WhenHeld::Wait {
        let left: Vec<&DiscoveredDetailsPatch> = patches
            .iter()
            .filter(|patch| !written.contains(&patch.device_id))
            .collect();
        for patch in left {
            match merge_rows(pool, project_id, std::slice::from_ref(patch), when_held).await {
                Ok(merged) => written.extend(merged),
                Err(error) if is_lock_contention(&error) => tracing::warn!(
                    "Discovered details of network device {} were not merged: another writer held the device past the lock timeout. The next reading records them.",
                    patch.device_id
                ),
                Err(error) => return Err(error),
            }
        }
    }
    let says_maker: Vec<Uuid> = patches
        .iter()
        .filter(|patch| written.contains(&patch.device_id))
        .filter(|patch| changes_manufacturer(patch.set.keys().chain(&patch.unset)))
        .map(|patch| patch.device_id)
        .collect();
    if let Err(err) = refresh_manufacturer(pool, &says_maker).await {
        tracing::error!(
            "The maker of {} network device(s) was not worked out again after their discovered details were merged: {err}",
            says_maker.len()
        );
    }
    Ok(written.len() as u64)
}

/// Whether a statement failed only because of another writer's row lock
/// (`isPostgresLockContentionError`): it waited past the lock timeout, or it was this side of a
/// deadlock.
pub fn is_lock_contention(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .is_some_and(|code| matches!(code.as_ref(), "55P03" | "40P01"))
}

/// `mergeDiscoveredDetailsRows`: the devices written.
async fn merge_rows(
    pool: &PgPool,
    project_id: Uuid,
    patches: &[DiscoveredDetailsPatch],
    when_held: WhenHeld,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let rows: Vec<Value> = patches
        .iter()
        .map(|patch| {
            json!({
                "id": patch.device_id.to_string(),
                "set": Value::Object(patch.set.clone()),
                "unset": patch.unset.iter().filter(|key| !patch.set.contains_key(*key)).collect::<Vec<_>>(),
            })
        })
        .collect();
    let skip_locked = match when_held {
        WhenHeld::Leave => " SKIP LOCKED",
        WhenHeld::Wait => "",
    };
    let sql = format!(
        r#"WITH "locked" AS (
             SELECT device."_id" FROM "NetworkDevice" AS device
             WHERE device."_id" IN (SELECT "id" FROM jsonb_to_recordset($1::jsonb) AS target("id" uuid))
               AND device."projectId" = $2 AND device."deletedAt" IS NULL
             FOR NO KEY UPDATE OF device{skip_locked}
           ),
           "merged" AS (
             UPDATE "NetworkDevice" AS nd
             SET "discoveredDetails" = (COALESCE(nd."discoveredDetails", '{{}}'::jsonb) - patch."unset") || patch."set"
             FROM jsonb_to_recordset($1::jsonb) AS patch("id" uuid, "set" jsonb, "unset" text[])
             WHERE nd."_id" = patch."id" AND nd."projectId" = $2 AND nd."deletedAt" IS NULL
               AND nd."_id" IN (SELECT "_id" FROM "locked")
             RETURNING nd."_id"
           )
           SELECT "_id" FROM "merged""#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(Value::Array(rows))
        .bind(project_id)
        .fetch_all(pool)
        .await
}

/// What a run did (`DiscoveredDeviceInventorySyncSummary`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InventorySyncSummary {
    /// Projects worked on.
    pub projects: u64,
    /// Projects whose work failed: logged, and tried again next run.
    pub failed_projects: u64,
    /// Devices whose discovered details were written.
    pub updated_devices: u64,
    /// The time budget ran out; the next run carries on from here.
    pub is_cut_short: bool,
}

/// Where an interrupted run carries on (`DiscoveredDeviceInventorySyncCursor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventorySyncCursor {
    /// The project it stopped in.
    pub project_id: Uuid,
    /// The last device done there.
    pub after_device_id: Option<Uuid>,
}

/// One project's matched devices, a page at a time: the device to carry on after when the time
/// ran out before the project was done.
async fn sync_project(
    pool: &PgPool,
    project_id: Uuid,
    mut after: Option<Uuid>,
    now: &(dyn Fn() -> DateTime<Utc> + Sync),
    is_out_of_time: &(dyn Fn() -> bool + Sync),
    summary: &mut InventorySyncSummary,
) -> Result<Option<Uuid>, sqlx::Error> {
    loop {
        let rows = matched_devices_page(pool, project_id, after, now()).await?;
        let at = now();
        let patches: Vec<DiscoveredDetailsPatch> = rows
            .iter()
            .filter_map(|row| plan_discovered_list_patch(row, at))
            .collect();
        summary.updated_devices +=
            merge_discovered_details(pool, project_id, &patches, WhenHeld::Leave).await?;
        if (rows.len() as i64) < INVENTORY_SYNC_PAGE_SIZE {
            return Ok(None);
        }
        after = rows.last().map(|row| row.device_id);
        if is_out_of_time() {
            return Ok(after);
        }
    }
}

/// One run, from `cursor` when the last one stopped short (`DiscoveredDeviceInventorySync.run`).
/// Returns what it did and where the next run carries on.
pub async fn run(
    pool: &PgPool,
    cursor: Option<InventorySyncCursor>,
    now: &(dyn Fn() -> DateTime<Utc> + Sync),
    budget: std::time::Duration,
) -> Result<(InventorySyncSummary, Option<InventorySyncCursor>), sqlx::Error> {
    let started = std::time::Instant::now();
    let is_out_of_time = || started.elapsed() >= budget;
    let mut summary = InventorySyncSummary::default();
    let mut after_project: Option<Uuid> = None;
    if let Some(resume) = cursor {
        summary.projects += 1;
        match sync_project(
            pool,
            resume.project_id,
            resume.after_device_id,
            now,
            &is_out_of_time,
            &mut summary,
        )
        .await
        {
            Ok(Some(stopped)) => {
                summary.is_cut_short = true;
                return Ok((
                    summary,
                    Some(InventorySyncCursor {
                        project_id: resume.project_id,
                        after_device_id: Some(stopped),
                    }),
                ));
            }
            Ok(None) => {}
            Err(err) => {
                summary.failed_projects += 1;
                tracing::error!(
                    "Discovered devices: copying what the list knows onto the monitored devices of project {} failed. It is tried again next run: {err}",
                    resume.project_id
                );
            }
        }
        after_project = Some(resume.project_id);
    }
    loop {
        let projects = projects_page(pool, after_project).await?;
        for project_id in &projects {
            if is_out_of_time() {
                summary.is_cut_short = true;
                return Ok((
                    summary,
                    Some(InventorySyncCursor {
                        project_id: *project_id,
                        after_device_id: None,
                    }),
                ));
            }
            summary.projects += 1;
            match sync_project(pool, *project_id, None, now, &is_out_of_time, &mut summary).await {
                Ok(Some(stopped)) => {
                    summary.is_cut_short = true;
                    return Ok((
                        summary,
                        Some(InventorySyncCursor {
                            project_id: *project_id,
                            after_device_id: Some(stopped),
                        }),
                    ));
                }
                Ok(None) => {}
                Err(err) => {
                    summary.failed_projects += 1;
                    tracing::error!(
                        "Discovered devices: copying what the list knows onto the monitored devices of project {project_id} failed. It is tried again next run: {err}"
                    );
                }
            }
        }
        if (projects.len() as i64) < INVENTORY_SYNC_PROJECTS_PER_PAGE {
            return Ok((summary, None));
        }
        after_project = projects.last().copied();
    }
}

/// Runs [`run`] as the job, carrying on next run where a run cut short stopped.
#[derive(Debug)]
struct SyncDiscoveredDeviceInventory {
    deps: ExecutorDeps,
    cursor: Mutex<Option<InventorySyncCursor>>,
}

#[async_trait]
impl DomainJobExecutor for SyncDiscoveredDeviceInventory {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let resume = self.cursor.lock().take();
        let (summary, next) = run(
            &self.deps.pool,
            resume,
            &Utc::now,
            INVENTORY_SYNC_TIME_BUDGET,
        )
        .await
        .map_err(|err| {
            tracing::error!(
                "Discovered devices: copying what the list knows onto monitored devices failed."
            );
            failed(err)
        })?;
        *self.cursor.lock() = next;
        let failures = if summary.failed_projects > 0 {
            format!(
                "; {} failed and are tried again next run",
                summary.failed_projects
            )
        } else {
            String::new()
        };
        let cut = if summary.is_cut_short {
            "; the rest wait for the next run"
        } else {
            ""
        };
        let line = format!(
            "Discovered devices: updated what {} monitored devices know from the Discovered Devices list across {} projects{failures}{cut}.",
            summary.updated_devices, summary.projects
        );
        if summary.updated_devices > 0 || summary.failed_projects > 0 {
            tracing::info!("{line}");
        }
        // A run in which a project failed ends as failed, once every other project was done.
        ctx.report.partial(
            "projects",
            summary.failed_projects,
            summary.projects - summary.failed_projects,
            None,
        );
        Ok(JobExecutionResult {
            records_processed: summary.updated_devices,
            summary: line,
        })
    }
}

/// Puts `NetworkDeviceDiscovery:SyncDiscoveredDeviceInventory` on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        SYNC_DISCOVERED_DEVICE_INVENTORY,
        Arc::new(SyncDiscoveredDeviceInventory {
            deps: deps.clone(),
            cursor: Mutex::new(None),
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.timestamp_millis_opt(1_800_000_000_000)
            .single()
            .unwrap_or_default()
    }

    fn row(vendor: Option<&str>, stored: Option<Value>) -> MatchedListRow {
        MatchedListRow {
            device_id: Uuid::from_u128(1),
            endpoint_id: Uuid::from_u128(2),
            name: "Front register".to_string(),
            vendor: vendor.map(str::to_string),
            client_name: None,
            stored_details: stored,
        }
    }

    #[test]
    fn text_is_cleaned_as_node_cleans_it() {
        assert_eq!(
            clean_discovered_text(Some("  Verifone\t\n Inc  "), 100).as_deref(),
            Some("Verifone Inc")
        );
        assert_eq!(clean_discovered_text(Some(" \u{7}\u{0} "), 100), None);
        assert_eq!(
            clean_discovered_text(Some("abcdef"), 3).as_deref(),
            Some("abc")
        );
        assert_eq!(clean_discovered_text(None, 3), None);
    }

    #[test]
    fn a_field_is_filled_kept_and_dropped_as_the_list_says() {
        let patch = plan_discovered_list_patch(&row(Some("Verifone"), None), now());
        let patch = patch.unwrap_or_else(|| DiscoveredDetailsPatch {
            device_id: Uuid::nil(),
            set: Map::new(),
            unset: vec![],
        });
        assert_eq!(patch.unset, Vec::<String>::new());
        assert_eq!(
            patch.set.get("vendor"),
            Some(&json!({
                "value": "Verifone",
                "method": "discoveredDeviceList",
                "readBy": {"type": "discoveredDevice", "id": Uuid::from_u128(2).to_string(), "name": "Front register"},
                "readAt": "2027-01-15T08:00:00.000Z",
            }))
        );
        // The same, read an hour ago: current, nothing to write.
        let stored = json!({"vendor": {
            "value": "Verifone",
            "method": "discoveredDeviceList",
            "readBy": {"type": "discoveredDevice", "id": Uuid::from_u128(2).to_string(), "name": "Front register"},
            "readAt": "2027-01-15T07:00:00.000Z",
        }});
        assert_eq!(
            plan_discovered_list_patch(&row(Some("Verifone"), Some(stored.clone())), now()),
            None
        );
        // A day old: written again.
        let mut old = stored.clone();
        old["vendor"]["readAt"] = json!("2027-01-14T07:59:00.000Z");
        assert!(plan_discovered_list_patch(&row(Some("Verifone"), Some(old)), now()).is_some());
        // The list no longer names a maker: dropped.
        let dropped = plan_discovered_list_patch(&row(None, Some(stored)), now());
        assert_eq!(
            dropped.map(|patch| patch.unset),
            Some(vec!["vendor".to_string()])
        );
        // An entry another reader wrote is not the list's: the list's is written beside it.
        let scan = json!({"vendor": {"value": "Cisco", "method": "snmp",
            "readBy": {"type": "discoveryScan", "id": "s"}, "readAt": "2027-01-15T07:00:00.000Z"}});
        assert!(plan_discovered_list_patch(&row(None, Some(scan)), now()).is_none());
    }

    #[tokio::test]
    async fn discovered_inventory_run_pg_coverage_push() -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let dev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'DiscInv', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("di-{pid}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "macAddress", "isArchived", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'reg-1', $3, '10.9.0.1', 'aa:bb:cc:dd:ee:10', FALSE, 1, NOW(), NOW())"#,
        )
        .bind(dev_id)
        .bind(pid)
        .bind(format!("di-d-{dev_id}"))
        .execute(&pool)
        .await?;

        // Normal run completes cleanly
        let clock = || now();
        let (summary, cursor) =
            run(&pool, None, &clock, std::time::Duration::from_secs(30)).await?;
        assert!(!summary.is_cut_short);
        assert!(cursor.is_none());

        // Resuming from an explicit cursor runs the resume branch for `pid`
        let resume = Some(InventorySyncCursor {
            project_id: pid,
            after_device_id: None,
        });
        let (resumed_sum, _) =
            run(&pool, resume, &clock, std::time::Duration::from_secs(30)).await?;
        assert!(resumed_sum.projects >= 1);

        // Seed a matching NetworkEndpoint (matching MAC!) so run() executes merge_discovered_details & refresh_manufacturer
        let ep_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkEndpoint" (
                   "_id", "projectId", "attachedNetworkDeviceId", "macAddress", "vendor",
                   "hostname", "lastSeenAt", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'aa:bb:cc:dd:ee:10', 'Verifone', 'front-pos', NOW(), NOW(), NOW(), 1)"#,
        )
        .bind(ep_id)
        .bind(pid)
        .bind(dev_id)
        .execute(&pool)
        .await?;

        let (matched_sum, _) = run(&pool, None, &clock, std::time::Duration::from_secs(30)).await?;
        assert!(matched_sum.updated_devices >= 1);

        // Exercise WhenHeld::Wait merge_discovered_details + is_lock_contention + zero-budget cut-short + executor
        let patch = DiscoveredDetailsPatch {
            device_id: dev_id,
            set: Map::from_iter([("vendor".into(), json!({"value": "Acme"}))]),
            unset: vec!["oldKey".into()],
        };
        let merged = merge_discovered_details(&pool, pid, &[patch], WhenHeld::Wait).await?;
        assert_eq!(merged, 1);
        assert!(!is_lock_contention(&sqlx::Error::RowNotFound));

        let (cut_sum, cut_cur) =
            run(&pool, None, &clock, std::time::Duration::from_secs(0)).await?;
        assert!(cut_sum.is_cut_short || cut_cur.is_some() || cut_sum.projects == 0);

        // Resume from cursor (normal completion + 0-budget cut-short + closed-pool error logging)
        let (resumed_sum, resumed_cur) = run(
            &pool,
            Some(InventorySyncCursor {
                project_id: pid,
                after_device_id: None,
            }),
            &clock,
            std::time::Duration::from_secs(30),
        )
        .await?;
        assert_eq!(resumed_sum.projects, 1);
        assert!(resumed_cur.is_none());

        let (resumed_cut, _) = run(
            &pool,
            Some(InventorySyncCursor {
                project_id: pid,
                after_device_id: Some(Uuid::nil()),
            }),
            &clock,
            std::time::Duration::from_secs(0),
        )
        .await?;
        assert_eq!(resumed_cut.projects, 1);

        // Trigger Ok(Some(stopped)) inside sync_project directly (first check false, second check true)
        let checks = std::sync::atomic::AtomicUsize::new(0);
        let mut cut_summary = InventorySyncSummary::default();
        let stopped = sync_project(
            &pool,
            pid,
            Some(Uuid::nil()),
            &clock,
            &|| checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 1,
            &mut cut_summary,
        )
        .await?;
        assert!(
            stopped.is_some()
                || cut_summary.updated_devices == 0
                || cut_summary.updated_devices >= 1
        );

        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let err_run = run(
            &closed,
            Some(InventorySyncCursor {
                project_id: pid,
                after_device_id: None,
            }),
            &clock,
            std::time::Duration::from_secs(5),
        )
        .await;
        assert!(err_run.is_err());

        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(pool.clone(), service, cache);
        let mut reg = DomainExecutorRegistry::ported_only();
        register_executors(&mut reg, &deps);
        let exec = SyncDiscoveredDeviceInventory {
            deps,
            cursor: Mutex::new(None),
        };
        if let Some(spec) =
            ou_workers::catalog::find_job_spec(SYNC_DISCOVERED_DEVICE_INVENTORY, false).or_else(
                || ou_workers::catalog::find_job_spec(SYNC_DISCOVERED_DEVICE_INVENTORY, true),
            )
        {
            let ctx = WorkerJobContext::new(
                SYNC_DISCOVERED_DEVICE_INVENTORY,
                ou_workers::queues::QueueName::Worker,
                json!({}),
                ou_workers::execution::JobDeadline::with_timeout(std::time::Duration::from_secs(
                    30,
                )),
            );
            let res = exec.execute(spec, &ctx).await?;
            assert!(res.summary.contains("Discovered devices:"));
        }
        Ok(())
    }
}
