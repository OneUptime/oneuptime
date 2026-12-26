//! The Discovered Devices list (`NetworkEndpoint`): what a device's walk, or a network
//! controller's read, saw plugged into what, as Node's `NetworkEndpointService` and
//! `EndpointAttachmentUtil` keep it.
//!
//! - **A walk** reads a switch's forwarding table and a router's ARP table: which MACs are on
//!   which port and which addresses they have. A port with a neighbour that speaks LLDP or CDP
//!   is an uplink, so what is learned there is elsewhere. A MAC only the ARP table has is
//!   attached to the router, unless another device already has it.
//! - **A controller** knows better: what it placed stays as it placed it for six hours,
//!   whatever a walk says, and then goes back to the walks.
//! - A row is written when what is seen changed, else only once every quarter of an hour, the
//!   MACs spread over it, so a large network's list is not written whole at every walk.
//!
//! Two walks may see the same MAC at once: a row another writer holds is left for the next
//! walk, and one made meanwhile is updated.

use crate::infra_jobs::discovered_inventory::is_lock_contention;
use crate::network_controller::meraki::{normalize_mac, substring_utf16};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;
use uuid::Uuid;

/// `ColumnLength.ShortText`.
const SHORT_TEXT: usize = 100;
/// Rows one statement writes (`UPSERT_BATCH_SIZE`).
const WRITE_CHUNK: usize = 500;
/// Sightings decided on at a time (`CONTROLLER_CLIENT_CHUNK_SIZE`).
const DECIDE_CHUNK: usize = 5000;
/// The MACs one walk may bring (`LIMIT_MAX`).
const MAX_ENDPOINTS_PER_WALK: usize = 10_000;
/// How often an unchanged row is written (`ENDPOINT_LAST_SEEN_REFRESH_MS`), and over how many
/// groups the MACs are spread (`ENDPOINT_REFRESH_GROUPS`).
const LAST_SEEN_REFRESH_MS: i64 = 15 * 60 * 1000;
const REFRESH_GROUPS: u64 = 15;

/// How long what a controller placed stays as it placed it
/// (`CONTROLLER_SIGHTING_CURRENT_FOR_MS`).
fn controller_sighting_current_for() -> Duration {
    Duration::hours(6)
}

/// The makers of the MAC prefixes (`Data/OuiVendors.json`): a maker and its prefixes a line.
static VENDORS_BY_PREFIX: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    include_str!("../data/oui-vendors.tsv")
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .flat_map(|(vendor, prefixes)| prefixes.split(' ').map(move |prefix| (prefix, vendor)))
        .collect()
});

/// `OuiLookupUtil.lookupVendor`: who made the device with this MAC.
pub fn vendor_of_mac(mac: &str) -> Option<&'static str> {
    let prefix: String = normalize_mac(mac)?
        .replace(':', "")
        .chars()
        .take(6)
        .collect();
    VENDORS_BY_PREFIX.get(prefix.as_str()).copied()
}

fn short_text(value: Option<&str>) -> Option<String> {
    value
        .map(|value| substring_utf16(value, SHORT_TEXT).to_string())
        .filter(|value| !value.is_empty())
}

/// Where a device was seen plugged in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attachment {
    /// The port's interface index.
    pub interface_index: Option<i32>,
    /// The port, or the SSID.
    pub port_name: Option<String>,
    /// The VLAN.
    pub vlan_id: Option<i32>,
}

/// The address a device was seen with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressSighting {
    /// The address.
    pub address: String,
    /// The router's interface it was seen on.
    pub router_interface_index: Option<i32>,
}

/// What a controller adds to a sighting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControllerSighting {
    /// The controller's kind (`meraki`).
    pub source: String,
    /// What it calls the device.
    pub hostname: Option<String>,
    /// When it last saw it.
    pub seen_at: DateTime<Utc>,
}

/// A device seen on a network device (`EndpointSighting`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sighting {
    /// Its MAC, as [`normalize_mac`] spells one.
    pub mac: String,
    /// The network device it was seen on.
    pub device_id: Uuid,
    /// That device's site.
    pub site_id: Option<Uuid>,
    /// The port it was seen on.
    pub attachment: Option<Attachment>,
    /// The address it was seen with.
    pub address: Option<AddressSighting>,
    /// The controller that saw it; none for a walk.
    pub controller: Option<ControllerSighting>,
    /// Who the controller says made it, for a MAC whose prefix does not say.
    pub vendor: Option<String>,
}

/// A row of the list as it stands.
#[derive(Debug, Clone, Default)]
struct ExistingRow {
    attached_device_id: Option<Uuid>,
    interface_index: Option<i32>,
    port_name: Option<String>,
    vlan_id: Option<i32>,
    ip_address: Option<String>,
    site_id: Option<Uuid>,
    hostname: Option<String>,
    source: Option<String>,
    attachment_seen_at: Option<DateTime<Utc>>,
    first_seen_at: Option<DateTime<Utc>>,
    last_seen_at: Option<DateTime<Utc>>,
}

impl ExistingRow {
    /// The controller that placed the row. `fdb` and `arp` are a walk's: OneUptime wrote them
    /// there for a while, where a walk leaves nothing.
    fn controller_source(&self) -> Option<&str> {
        self.source
            .as_deref()
            .filter(|source| !matches!(*source, "" | "fdb" | "arp"))
    }
}

/// What a sighting writes (`EndpointUpsertDecision`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Write {
    is_create: bool,
    set_attachment: bool,
    interface_index: Option<i32>,
    port_name: Option<String>,
    vlan_id: Option<i32>,
    ip_address: Option<String>,
    source: Option<String>,
    hostname: Option<String>,
    last_seen_at: DateTime<Utc>,
    attachment_seen_at: Option<DateTime<Utc>>,
}

/// `endpointRefreshSlot`: which quarter of an hour a time is in, for this MAC's group.
fn refresh_slot(at: DateTime<Utc>, mac: &str) -> i64 {
    let hex: String = mac.chars().filter(char::is_ascii_hexdigit).collect();
    let group = u64::from_str_radix(&hex, 16).unwrap_or(0) % REFRESH_GROUPS;
    let shift = group as i64 * LAST_SEEN_REFRESH_MS / REFRESH_GROUPS as i64;
    (at.timestamp_millis() + shift).div_euclid(LAST_SEEN_REFRESH_MS)
}

/// `decideUpsert`: what a sighting writes, or `None` when the row already says it, or says
/// something that counts for more.
fn decide(existing: Option<&ExistingRow>, seen: &Sighting, now: DateTime<Utc>) -> Option<Write> {
    if seen.attachment.is_none() && seen.address.is_none() {
        return None;
    }
    if let (None, Some(row)) = (&seen.controller, existing) {
        let is_held_by_controller = row.controller_source().is_some()
            && row
                .last_seen_at
                .is_some_and(|at| now - at <= controller_sighting_current_for());
        // The row's own device saw it later than this walk did.
        let is_older = row.attached_device_id == Some(seen.device_id)
            && row.attachment_seen_at.is_some_and(|at| now < at);
        if is_held_by_controller || is_older {
            return None;
        }
    }
    let mut write = Write {
        is_create: existing.is_none(),
        ip_address: seen.address.as_ref().map(|seen| seen.address.clone()),
        last_seen_at: now,
        ..Write::default()
    };
    if let Some(attachment) = &seen.attachment {
        write.set_attachment = true;
        write.interface_index = attachment.interface_index;
        write.port_name = attachment.port_name.clone();
        write.vlan_id = attachment.vlan_id;
    } else {
        let is_attached_elsewhere = existing
            .and_then(|row| row.attached_device_id)
            .is_some_and(|device| device != seen.device_id);
        if !is_attached_elsewhere {
            write.set_attachment = true;
            write.interface_index = seen
                .address
                .as_ref()
                .and_then(|seen| seen.router_interface_index);
        }
    }
    if write.set_attachment {
        write.attachment_seen_at = Some(
            seen.controller
                .as_ref()
                .map_or(now, |controller| controller.seen_at),
        );
    }
    if let Some(controller) = &seen.controller {
        write.source = Some(controller.source.clone());
        write.hostname = controller.hostname.clone();
        write.last_seen_at = existing
            .and_then(|row| row.last_seen_at)
            .map_or(controller.seen_at, |at| at.max(controller.seen_at));
        let port = seen
            .attachment
            .as_ref()
            .and_then(|attachment| attachment.port_name.as_ref());
        if let Some(row) = existing {
            // A controller names ports, not their indexes: the one a walk found stays.
            if row.attached_device_id == Some(seen.device_id) && row.port_name.as_ref() == port {
                write.interface_index = row.interface_index;
            }
        }
    }
    let is_unchanged = existing.is_some_and(|row| is_unchanged(row, &write, seen, now));
    (!is_unchanged).then_some(write)
}

/// `isUnchangedSighting`: nothing new, and the row was written this quarter of an hour.
fn is_unchanged(row: &ExistingRow, write: &Write, seen: &Sighting, now: DateTime<Utc>) -> bool {
    let (Some(_), Some(last_seen_at)) = (row.first_seen_at, row.last_seen_at) else {
        return false;
    };
    if refresh_slot(now, &seen.mac) > refresh_slot(last_seen_at, &seen.mac) {
        return false;
    }
    let says_new = |new: &Option<String>, held: &Option<String>| new.is_some() && new != held;
    if says_new(&write.ip_address, &row.ip_address)
        || write.source.as_deref().unwrap_or("") != row.source.as_deref().unwrap_or("")
        || says_new(&write.hostname, &row.hostname)
    {
        return false;
    }
    if !write.set_attachment {
        return true;
    }
    let is_moved = row.attached_device_id != Some(seen.device_id)
        || (write.interface_index.is_some() && write.interface_index != row.interface_index)
        || says_new(&write.port_name, &row.port_name)
        || (write.vlan_id.is_some() && write.vlan_id != row.vlan_id)
        || (seen.site_id.is_some() && seen.site_id != row.site_id);
    !is_moved
}

/// What a write did (`EndpointWriteCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WriteCounts {
    /// Rows written.
    pub written: usize,
    /// Rows left for the next walk: another writer held them, or they were deleted meanwhile.
    pub skipped: usize,
}

type Planned<'a> = Vec<(&'a Sighting, Write)>;

async fn existing_rows(
    pool: &PgPool,
    project_id: Uuid,
    macs: &[String],
) -> Result<HashMap<String, ExistingRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "macAddress", "attachedNetworkDeviceId", "attachedInterfaceIndex",
             "attachedPortName", "vlanId", "ipAddress", "siteId", "hostname",
             "attachmentSource", "attachmentSeenAt", "firstSeenAt", "lastSeenAt"
           FROM "NetworkEndpoint"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "macAddress" = ANY($2::text[])"#,
    )
    .bind(project_id)
    .bind(macs)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("macAddress")?,
                ExistingRow {
                    attached_device_id: row.try_get("attachedNetworkDeviceId")?,
                    interface_index: row.try_get("attachedInterfaceIndex")?,
                    port_name: row.try_get("attachedPortName")?,
                    vlan_id: row.try_get("vlanId")?,
                    ip_address: row.try_get("ipAddress")?,
                    site_id: row.try_get("siteId")?,
                    hostname: row.try_get("hostname")?,
                    source: row.try_get("attachmentSource")?,
                    attachment_seen_at: row.try_get("attachmentSeenAt")?,
                    first_seen_at: row.try_get("firstSeenAt")?,
                    last_seen_at: row.try_get("lastSeenAt")?,
                },
            ))
        })
        .collect()
}

/// The creates and the updates of some sightings.
async fn plan<'a>(
    pool: &PgPool,
    project_id: Uuid,
    sightings: &[&'a Sighting],
    now: DateTime<Utc>,
) -> Result<(Planned<'a>, Planned<'a>), sqlx::Error> {
    let macs: Vec<String> = sightings.iter().map(|seen| seen.mac.clone()).collect();
    let existing = existing_rows(pool, project_id, &macs).await?;
    Ok(sightings
        .iter()
        .filter_map(|seen| Some((*seen, decide(existing.get(&seen.mac), seen, now)?)))
        .partition(|(_, write)| write.is_create))
}

/// Writes what was seen (`writeSightings`): each MAC once.
pub async fn write_sightings(
    pool: &PgPool,
    project_id: Uuid,
    sightings: &[Sighting],
    now: DateTime<Utc>,
) -> Result<WriteCounts, sqlx::Error> {
    let mut by_mac: BTreeMap<&str, &Sighting> = BTreeMap::new();
    for seen in sightings {
        by_mac.entry(&seen.mac).or_insert(seen);
    }
    let sightings: Vec<&Sighting> = by_mac.into_values().collect();
    let mut counts = WriteCounts::default();
    for chunk in sightings.chunks(DECIDE_CHUNK) {
        let (creates, mut updates) = plan(pool, project_id, chunk, now).await?;
        let mut made_meanwhile: Vec<&Sighting> = Vec::new();
        for rows in creates.chunks(WRITE_CHUNK) {
            match insert_rows(pool, project_id, rows).await? {
                None => counts.skipped += rows.len(),
                Some(inserted) => {
                    counts.written += inserted.len();
                    made_meanwhile.extend(
                        rows.iter()
                            .map(|(seen, _)| *seen)
                            .filter(|seen| !inserted.contains(&seen.mac)),
                    );
                }
            }
        }
        if !made_meanwhile.is_empty() {
            // Another walk made them since: they are updated as its rows.
            let (gone, again) = plan(pool, project_id, &made_meanwhile, now).await?;
            counts.skipped += gone.len();
            updates.extend(again);
        }
        for rows in updates.chunks(WRITE_CHUNK) {
            let written = update_rows(pool, project_id, rows).await?.unwrap_or(0);
            counts.written += written;
            counts.skipped += rows.len() - written;
        }
    }
    Ok(counts)
}

/// A statement's answer; `None` when it met another writer's lock and gave up
/// (`isPostgresLockContentionError`).
fn unless_held<T>(answered: Result<T, sqlx::Error>, rows: usize) -> Result<Option<T>, sqlx::Error> {
    match answered {
        Ok(answer) => Ok(Some(answer)),
        Err(error) => {
            if !is_lock_contention(&error) {
                return Err(error);
            }
            tracing::warn!(
                "Discovered devices: {rows} were left for the next walk: their statement met another writer's row lock past the lock timeout, or a deadlock ({error})."
            );
            Ok(None)
        }
    }
}

/// `bulkInsertEndpoints`: the MACs that were inserted; a row made meanwhile is none of them.
async fn insert_rows(
    pool: &PgPool,
    project_id: Uuid,
    rows: &[(&Sighting, Write)],
) -> Result<Option<HashSet<String>>, sqlx::Error> {
    let vendors: Vec<Option<String>> = rows
        .iter()
        .map(|(seen, _)| {
            short_text(vendor_of_mac(&seen.mac)).or_else(|| short_text(seen.vendor.as_deref()))
        })
        .collect();
    let answered = sqlx::query_scalar::<_, String>(
        r#"INSERT INTO "NetworkEndpoint" (
             "projectId", "macAddress", "ipAddress", "vendor", "attachedNetworkDeviceId",
             "attachedInterfaceIndex", "attachedPortName", "vlanId", "siteId",
             "firstSeenAt", "lastSeenAt", "coarseLastSeenAt", "version",
             "hostname", "attachmentSource", "attachmentSeenAt", "createdByActorType")
           SELECT $1, seen."mac", seen."ip", seen."vendor", seen."device", seen."index",
             seen."port", seen."vlan", seen."site", seen."at", seen."at", seen."at", 0,
             seen."hostname", seen."source", seen."attachedAt", 'System'
           FROM UNNEST($2::text[], $3::text[], $4::text[], $5::uuid[], $6::int[], $7::text[],
                       $8::int[], $9::uuid[], $10::timestamptz[], $11::text[], $12::text[],
                       $13::timestamptz[])
             AS seen("mac", "ip", "vendor", "device", "index", "port", "vlan", "site", "at",
                     "hostname", "source", "attachedAt")
           ON CONFLICT ("projectId", "macAddress") WHERE "deletedAt" IS NULL DO NOTHING
           RETURNING "macAddress""#,
    )
    .bind(project_id)
    .bind(each(rows, |seen, _| seen.mac.clone()))
    .bind(each(rows, |_, write| write.ip_address.clone()))
    .bind(vendors)
    .bind(each(rows, |seen, _| seen.device_id))
    .bind(each(rows, |_, write| write.interface_index))
    .bind(each(rows, |_, write| write.port_name.clone()))
    .bind(each(rows, |_, write| write.vlan_id))
    .bind(each(rows, |seen, _| seen.site_id))
    .bind(each(rows, |_, write| write.last_seen_at))
    .bind(each(rows, |_, write| write.hostname.clone()))
    .bind(each(rows, |_, write| write.source.clone()))
    .bind(each(rows, |_, write| write.attachment_seen_at))
    .fetch_all(pool)
    .await;
    Ok(unless_held(answered, rows.len())?.map(|macs| macs.into_iter().collect()))
}

fn each<T>(rows: &[(&Sighting, Write)], value: impl Fn(&Sighting, &Write) -> T) -> Vec<T> {
    rows.iter()
        .map(|(seen, write)| value(seen, write))
        .collect()
}

/// `bulkUpdateEndpoints`: how many were written. What a sighting does not say stays.
async fn update_rows(
    pool: &PgPool,
    project_id: Uuid,
    rows: &[(&Sighting, Write)],
) -> Result<Option<usize>, sqlx::Error> {
    let attached = |write: &Write| write.set_attachment;
    let answered = sqlx::query_scalar::<_, String>(
        r#"WITH "observed" AS (
             SELECT * FROM UNNEST($2::text[], $3::bool[], $4::uuid[], $5::int[], $6::text[],
                                  $7::int[], $8::uuid[], $9::text[], $10::timestamptz[],
                                  $11::text[], $12::text[], $13::timestamptz[])
               AS seen("macAddress", "setAttachment", "deviceId", "attachedInterfaceIndex",
                       "attachedPortName", "vlanId", "siteId", "ipAddress", "lastSeenAt",
                       "hostname", "attachmentSource", "attachmentSeenAt")
           ),
           "locked" AS (
             SELECT e."_id" FROM "NetworkEndpoint" AS e
             INNER JOIN "observed" AS o ON o."macAddress" = e."macAddress"
             WHERE e."projectId" = $1 AND e."deletedAt" IS NULL
             FOR NO KEY UPDATE OF e SKIP LOCKED
           ),
           "written" AS (
             UPDATE "NetworkEndpoint" AS e
             SET
               "attachedNetworkDeviceId" = CASE WHEN v."setAttachment" THEN v."deviceId" ELSE e."attachedNetworkDeviceId" END,
               "attachedInterfaceIndex" = CASE
                 WHEN v."setAttachment" AND v."attachmentSource" IS NOT NULL THEN v."attachedInterfaceIndex"
                 WHEN v."setAttachment" THEN COALESCE(v."attachedInterfaceIndex", e."attachedInterfaceIndex")
                 ELSE e."attachedInterfaceIndex" END,
               "attachedPortName" = CASE WHEN v."setAttachment" THEN COALESCE(v."attachedPortName", e."attachedPortName") ELSE e."attachedPortName" END,
               "vlanId" = CASE WHEN v."setAttachment" THEN COALESCE(v."vlanId", e."vlanId") ELSE e."vlanId" END,
               "siteId" = CASE WHEN v."setAttachment" THEN COALESCE(v."siteId", e."siteId") ELSE e."siteId" END,
               "ipAddress" = COALESCE(v."ipAddress", e."ipAddress"),
               "firstSeenAt" = COALESCE(e."firstSeenAt", v."lastSeenAt"),
               "lastSeenAt" = GREATEST(e."lastSeenAt", v."lastSeenAt"),
               "coarseLastSeenAt" = CASE
                 WHEN e."coarseLastSeenAt" IS NULL
                   OR GREATEST(e."lastSeenAt", v."lastSeenAt") >= e."coarseLastSeenAt" + interval '24 hours'
                 THEN GREATEST(e."lastSeenAt", v."lastSeenAt")
                 ELSE e."coarseLastSeenAt" END,
               "hostname" = COALESCE(v."hostname", e."hostname"),
               "attachmentSource" = v."attachmentSource",
               "attachmentSeenAt" = CASE WHEN v."setAttachment" THEN v."attachmentSeenAt" ELSE e."attachmentSeenAt" END,
               "updatedAt" = now()
             FROM "observed" AS v
             WHERE e."projectId" = $1
               AND e."macAddress" = v."macAddress"
               AND e."deletedAt" IS NULL
               AND e."_id" IN (SELECT "_id" FROM "locked")
               AND NOT COALESCE(
                 v."attachmentSource" IS NULL
                 AND e."attachedNetworkDeviceId" = v."deviceId"
                 AND e."attachmentSeenAt" > v."attachmentSeenAt",
                 false)
             RETURNING e."macAddress"
           )
           SELECT "macAddress" FROM "written""#,
    )
    .bind(project_id)
    .bind(each(rows, |seen, _| seen.mac.clone()))
    .bind(each(rows, |_, write| attached(write)))
    .bind(each(rows, |seen, write| attached(write).then_some(seen.device_id)))
    .bind(each(rows, |_, write| write.interface_index))
    .bind(each(rows, |_, write| write.port_name.clone()))
    .bind(each(rows, |_, write| write.vlan_id))
    .bind(each(rows, |seen, write| seen.site_id.filter(|_| attached(write))))
    .bind(each(rows, |_, write| write.ip_address.clone()))
    .bind(each(rows, |_, write| write.last_seen_at))
    .bind(each(rows, |_, write| write.hostname.clone()))
    .bind(each(rows, |_, write| write.source.clone()))
    .bind(each(rows, |_, write| write.attachment_seen_at))
    .fetch_all(pool)
    .await;
    Ok(unless_held(answered, rows.len())?.map(|macs| macs.len()))
}

/// A walk's tables, as its sightings are read from them (`EndpointWalkSnapshot`).
#[derive(Debug, Clone, Copy)]
pub struct Walk<'a> {
    /// What the device answered over SNMP.
    pub snmp: &'a Value,
    /// Its LLDP neighbours.
    pub lldp: Option<&'a Value>,
    /// Its CDP neighbours.
    pub cdp: Option<&'a Value>,
}

/// What a walk's tables say (`computeEndpointAttachments`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalkSightings {
    /// The MACs on the device's own ports, each with the port.
    pub attachments: BTreeMap<String, Attachment>,
    /// The addresses of the MACs in its ARP table.
    pub addresses: BTreeMap<String, AddressSighting>,
}

fn list<'a>(parent: Option<&'a Value>, key: &str) -> &'a [Value] {
    parent
        .and_then(|parent| parent.get(key))
        .map_or(&[][..], items)
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn int(row: &Value, key: &str) -> Option<i32> {
    let value = row.get(key)?;
    let number = value
        .as_i64()
        .or_else(|| value.as_str()?.trim().parse().ok())?;
    i32::try_from(number).ok()
}

fn said<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// `isGroupMac`: a multicast or broadcast address, which is no device's.
fn is_group_mac(mac: &str) -> bool {
    mac.get(..2)
        .and_then(|octet| u8::from_str_radix(octet, 16).ok())
        .is_some_and(|octet| octet & 1 != 0)
}

/// `computeEndpointAttachments`.
pub fn read_walk(walk: Walk<'_>) -> WalkSightings {
    let uplinks: HashSet<i32> = [walk.lldp, walk.cdp]
        .into_iter()
        .flatten()
        .flat_map(items)
        .filter_map(|neighbour| int(neighbour, "localInterfaceIndex"))
        .collect();
    let mut own_macs: HashSet<String> = HashSet::new();
    let mut port_names: HashMap<i32, String> = HashMap::new();
    for interface in list(Some(walk.snmp), "interfaces") {
        own_macs.extend(said(interface, "macAddress").and_then(normalize_mac));
        let index = int(interface, "index").or_else(|| int(interface, "interfaceIndex"));
        if let (Some(index), Some(name)) = (index, short_text(said(interface, "name"))) {
            port_names.insert(index, name);
        }
    }
    let mac_of = |row: &Value| {
        said(row, "macAddress")
            .and_then(normalize_mac)
            .filter(|mac| !is_group_mac(mac) && !own_macs.contains(mac))
    };

    // Of the ports a MAC is on, the one with the lowest index, VLAN and bridge port.
    let mut ports: BTreeMap<String, (i32, i32, i32)> = BTreeMap::new();
    for entry in list(Some(walk.snmp), "fdbEntries") {
        let is_learned =
            said(entry, "status").is_none_or(|status| status.eq_ignore_ascii_case("learned"));
        let (Some(mac), Some(index), true) =
            (mac_of(entry), int(entry, "interfaceIndex"), is_learned)
        else {
            continue;
        };
        if uplinks.contains(&index) {
            continue;
        }
        let port = (
            index,
            int(entry, "vlanId").unwrap_or(i32::MAX),
            int(entry, "bridgePort").unwrap_or(i32::MAX),
        );
        let held = ports.entry(mac).or_insert(port);
        *held = (*held).min(port);
    }
    let attachments = ports
        .into_iter()
        .map(|(mac, (index, vlan, _))| {
            let attachment = Attachment {
                interface_index: Some(index),
                port_name: port_names.get(&index).cloned(),
                vlan_id: (vlan != i32::MAX).then_some(vlan),
            };
            (mac, attachment)
        })
        .collect();

    // Of the addresses a MAC has, the first as text, on the lowest interface.
    let mut addresses: BTreeMap<String, (String, Option<i32>)> = BTreeMap::new();
    for entry in list(Some(walk.snmp), "arpEntries") {
        let is_invalid =
            said(entry, "entryType").is_some_and(|kind| kind.eq_ignore_ascii_case("invalid"));
        let (Some(mac), Some(address), false) = (
            mac_of(entry),
            short_text(said(entry, "ipAddress")),
            is_invalid,
        ) else {
            continue;
        };
        let seen = (address, int(entry, "interfaceIndex"));
        let held = addresses.entry(mac).or_insert_with(|| seen.clone());
        if seen < *held {
            *held = seen;
        }
    }
    WalkSightings {
        attachments,
        addresses: addresses
            .into_iter()
            .map(|(mac, (address, router_interface_index))| {
                let seen = AddressSighting {
                    address,
                    router_interface_index,
                };
                (mac, seen)
            })
            .collect(),
    }
}

/// `upsertDiscoveredEndpoints`: what a device's walk saw, written to the list.
pub async fn write_walk(
    pool: &PgPool,
    project_id: Uuid,
    device_id: Uuid,
    site_id: Option<Uuid>,
    seen: &WalkSightings,
    now: DateTime<Utc>,
) -> Result<WriteCounts, sqlx::Error> {
    let macs: std::collections::BTreeSet<&String> = seen
        .attachments
        .keys()
        .chain(seen.addresses.keys())
        .collect();
    if macs.len() > MAX_ENDPOINTS_PER_WALK {
        tracing::warn!(
            "Discovered devices: device {device_id} reported {} MACs; capping this walk at {MAX_ENDPOINTS_PER_WALK}.",
            macs.len()
        );
    }
    let sightings: Vec<Sighting> = macs
        .into_iter()
        .take(MAX_ENDPOINTS_PER_WALK)
        .map(|mac| Sighting {
            mac: mac.clone(),
            device_id,
            site_id,
            attachment: seen.attachments.get(mac).cloned(),
            address: seen.addresses.get(mac).cloned(),
            controller: None,
            vendor: None,
        })
        .collect();
    write_sightings(pool, project_id, &sightings, now).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MAC: &str = "00:11:22:33:44:55";

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_965_600, 0).unwrap_or_default()
    }

    fn device(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn walked(on: Uuid, index: i32) -> Sighting {
        Sighting {
            mac: MAC.to_string(),
            device_id: on,
            site_id: None,
            attachment: Some(Attachment {
                interface_index: Some(index),
                ..Attachment::default()
            }),
            address: None,
            controller: None,
            vendor: None,
        }
    }

    fn placed(on: Uuid, port: &str, seen_at: DateTime<Utc>) -> Sighting {
        Sighting {
            attachment: Some(Attachment {
                port_name: Some(port.to_string()),
                ..Attachment::default()
            }),
            controller: Some(ControllerSighting {
                source: "meraki".to_string(),
                hostname: Some("printer".to_string()),
                seen_at,
            }),
            ..walked(on, 0)
        }
    }

    fn row(on: Uuid, index: i32, source: Option<&str>, seen_at: DateTime<Utc>) -> ExistingRow {
        ExistingRow {
            attached_device_id: Some(on),
            interface_index: Some(index),
            source: source.map(str::to_string),
            attachment_seen_at: Some(seen_at),
            first_seen_at: Some(seen_at),
            last_seen_at: Some(seen_at),
            ..ExistingRow::default()
        }
    }

    #[test]
    fn a_mac_s_prefix_names_its_maker() {
        assert_eq!(
            vendor_of_mac("00:00:00:12:34:56"),
            Some("XEROX CORPORATION")
        );
        assert_eq!(vendor_of_mac("not a mac"), None);
        assert!(VENDORS_BY_PREFIX.len() > 6900);
    }

    #[test]
    fn what_a_controller_placed_is_kept_for_six_hours() {
        let hours = |hours: i64| now() - Duration::hours(hours);
        let walk = walked(device(2), 7);
        let held = row(device(1), 3, Some("meraki"), hours(5));
        assert_eq!(decide(Some(&held), &walk, now()), None);
        let lapsed = row(device(1), 3, Some("meraki"), hours(7));
        let write = decide(Some(&lapsed), &walk, now()).unwrap_or_default();
        assert_eq!((write.interface_index, write.source), (Some(7), None));
        // What a walk wrote as its source is no controller's.
        let walked_before = row(device(1), 3, Some("fdb"), hours(1));
        assert!(decide(Some(&walked_before), &walk, now()).is_some());
    }

    #[test]
    fn an_arp_table_attaches_only_what_no_other_device_has() {
        let seen = Sighting {
            attachment: None,
            address: Some(AddressSighting {
                address: "10.0.0.9".to_string(),
                router_interface_index: Some(4),
            }),
            ..walked(device(9), 0)
        };
        let new = decide(None, &seen, now()).unwrap_or_default();
        assert!(new.is_create && new.set_attachment);
        assert_eq!(new.interface_index, Some(4));
        let elsewhere = row(device(1), 3, None, now() - Duration::hours(1));
        let write = decide(Some(&elsewhere), &seen, now()).unwrap_or_default();
        assert!(!write.set_attachment);
        assert_eq!(write.ip_address.as_deref(), Some("10.0.0.9"));
    }

    #[test]
    fn a_controller_s_sighting_keeps_the_port_index_a_walk_found() {
        let mut held = row(device(1), 12, None, now() - Duration::hours(1));
        held.port_name = Some("Port 7".to_string());
        let seen = placed(device(1), "Port 7", now());
        let write = decide(Some(&held), &seen, now()).unwrap_or_default();
        assert_eq!(write.interface_index, Some(12));
        assert_eq!(write.source.as_deref(), Some("meraki"));
        let moved = decide(Some(&held), &placed(device(1), "Port 8", now()), now());
        assert_eq!(moved.unwrap_or_default().interface_index, None);
        // Seen before what the row says: the row's time stays.
        let earlier = placed(device(1), "Port 7", now() - Duration::hours(3));
        let write = decide(Some(&held), &earlier, now()).unwrap_or_default();
        assert_eq!(write.last_seen_at, now() - Duration::hours(1));
    }

    #[test]
    fn an_unchanged_row_is_written_once_a_quarter_of_an_hour() {
        let walk = walked(device(1), 3);
        let slot = refresh_slot(now(), MAC);
        let same_slot = now() - Duration::seconds(1);
        let same_slot = if refresh_slot(same_slot, MAC) == slot {
            same_slot
        } else {
            now()
        };
        let current = row(device(1), 3, None, same_slot);
        assert_eq!(decide(Some(&current), &walk, now()), None);
        let older = row(device(1), 3, None, now() - Duration::minutes(16));
        assert!(decide(Some(&older), &walk, now()).is_some());
        let moved = walked(device(1), 4);
        assert!(decide(Some(&current), &moved, now()).is_some());
    }

    #[test]
    fn a_walk_is_read_without_its_uplinks_its_own_macs_and_what_is_no_device() {
        let snmp = json!({
            "interfaces": [
                { "index": 1, "name": "Gi0/1", "macAddress": "aa:00:00:00:00:01" },
                { "index": 2, "name": "Gi0/2" }
            ],
            "fdbEntries": [
                { "macAddress": "00-11-22-33-44-55", "interfaceIndex": 2, "vlanId": 30, "status": "learned" },
                { "macAddress": "00:11:22:33:44:55", "interfaceIndex": 2, "vlanId": 10 },
                // On the uplink, the switch's own, multicast, not learned, on no interface.
                { "macAddress": "00:11:22:33:44:66", "interfaceIndex": 1 },
                { "macAddress": "aa:00:00:00:00:01", "interfaceIndex": 2 },
                { "macAddress": "01:00:5e:00:00:01", "interfaceIndex": 2 },
                { "macAddress": "00:11:22:33:44:77", "interfaceIndex": 2, "status": "self" },
                { "macAddress": "00:11:22:33:44:88", "bridgePort": 2 }
            ],
            "arpEntries": [
                { "macAddress": "00:11:22:33:44:55", "ipAddress": "10.0.0.9", "interfaceIndex": 5 },
                { "macAddress": "00:11:22:33:44:55", "ipAddress": "10.0.0.10", "interfaceIndex": 5 },
                { "macAddress": "00:11:22:33:44:99", "ipAddress": "10.0.0.3", "entryType": "invalid" }
            ]
        });
        let lldp = json!([{ "localInterfaceIndex": 1 }]);
        let seen = read_walk(Walk {
            snmp: &snmp,
            lldp: Some(&lldp),
            cdp: None,
        });
        assert_eq!(
            seen.attachments,
            BTreeMap::from([(
                MAC.to_string(),
                Attachment {
                    interface_index: Some(2),
                    port_name: Some("Gi0/2".to_string()),
                    vlan_id: Some(10),
                }
            )])
        );
        assert_eq!(
            seen.addresses,
            BTreeMap::from([(
                MAC.to_string(),
                AddressSighting {
                    address: "10.0.0.10".to_string(),
                    router_interface_index: Some(5),
                }
            )])
        );
    }
}
