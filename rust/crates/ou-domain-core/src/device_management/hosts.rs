//! Each managed device is one host in Inventory (Node's `ManagedDeviceInventory`): the host
//! its own agent reports, found by name, else the one with its serial number, else one made
//! for it. The host carries what the service says of the device.
//!
//! Only what OneUptime wrote is OneUptime's to change: a value a person, or the agent, put
//! there stays. A host made for a device that turns out to be another is deleted when it holds
//! nothing else, and let go otherwise. A device that is gone has its host archived, and back
//! again if it returns, also once the device itself is deleted: a host people wrote on is kept
//! until they delete it (#20444).

use super::device::Provider;
use super::identity::{
    canonical, fallback_host_name, host_name, shared_names, unique_host_name, usable_serial,
};
use super::sync::{Owner, StoredDevice};
use crate::network_controller::meraki::{normalize_mac, substring_utf16};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::rollup::key_for_host;
use ou_db_pg::inventory_items::{
    written_by_a_person_sql, IS_ARCHIVED_BY_ONEUPTIME_SQL, MANAGED_DEVICE as RESOURCE_TYPE,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Devices worked on at a time (`PAGE_SIZE`).
const PAGE: usize = 500;
/// The services' own attributes (`MANAGED_DEVICE_SERVICE_ATTRIBUTE_NAMESPACES`).
const NAMESPACES: [&str; 4] = ["esper", "intune", "workspaceone", "soti"];

/// How much later a check-in is when it is worth writing (`LAST_SEEN_BUMP_MS`).
fn last_seen_bump() -> Duration {
    Duration::minutes(5)
}

/// How a device's host was found (`ManagedDeviceHostMatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HostMatch {
    Name,
    SerialNumber,
    Created,
}

impl HostMatch {
    fn as_str(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::SerialNumber => "serial-number",
            Self::Created => "created",
        }
    }
}

/// What OneUptime wrote on a host (`WrittenHostState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Written {
    attributes: BTreeMap<String, String>,
    display_name: String,
}

impl Written {
    /// `readWrittenHostState`.
    fn read(value: Option<&Value>) -> Self {
        let attributes = value
            .and_then(|state| state.get("attributes"))
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
            .collect();
        Self {
            attributes,
            display_name: value
                .and_then(|state| state.get("displayName"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        }
    }

    fn to_json(&self) -> Value {
        json!({ "attributes": self.attributes, "displayName": self.display_name })
    }
}

/// An Inventory item of a host (`ManagedDeviceHostCandidate`).
#[derive(Debug, Clone, Default, PartialEq)]
struct Item {
    id: Uuid,
    entity_key: String,
    source: String,
    resource_type: String,
    resource_id: Option<Uuid>,
    display_name: String,
    attributes: Map<String, Value>,
    /// Whether it holds what a person wrote.
    is_written_on: bool,
    /// Whether telemetry reports it too.
    is_reported: bool,
    is_archived: bool,
    /// Whether that was OneUptime, and no person since.
    is_archived_by_oneuptime: bool,
    /// Whether OneUptime ever archived it. In the list all the same, a person took it back.
    was_archived_by_oneuptime: bool,
    last_seen_at: Option<DateTime<Utc>>,
}

impl Item {
    fn is_of(&self, device: &StoredDevice) -> bool {
        self.resource_type == RESOURCE_TYPE && self.resource_id == Some(device.id)
    }

    /// What OneUptime wrote on it, as its device says. On one kept of a device that is deleted, that
    /// is all it says of itself.
    fn written(&self, by_device: &Written) -> Written {
        let mut written = by_device.clone();
        if self.source == "inventory" && self.resource_id.is_none() {
            let texts = self.attributes.iter();
            written.attributes = texts
                .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
                .collect();
        }
        written
    }
}

/// `normalizeHostIpAddresses`, as many as an Inventory item keeps.
fn addresses(said: &str) -> String {
    let mut seen = HashSet::new();
    let mut kept = String::new();
    let mut count = 0;
    for address in said.split(',').map(str::trim) {
        if address.is_empty() || !seen.insert(address.to_lowercase()) {
            continue;
        }
        let separator = if kept.is_empty() { "" } else { ", " };
        if count >= 32 || kept.len() + separator.len() + address.len() > 512 {
            break;
        }
        kept.push_str(separator);
        kept.push_str(address);
        count += 1;
    }
    kept
}

/// `getManagedDeviceHostAttributes`: what the service says of the device, under the keys every
/// machine's facts are kept under.
fn host_attributes(device: &StoredDevice, provider: Provider) -> BTreeMap<String, String> {
    let platform = device.platform();
    let said_system = device
        .detail("operatingSystem")
        .and_then(Value::as_str)
        .unwrap_or("");
    let serial = device.text("serialNumber");
    let mac = device.text("macAddress");
    let group = match device.text("groupPath") {
        "" => device.text("groupName"),
        path => path,
    };
    let namespace = provider.as_str();
    let only_if = |is: bool, text: &str| if is { text.to_string() } else { String::new() };
    [
        (
            "host.serial_number".to_string(),
            only_if(usable_serial(serial).is_some(), serial),
        ),
        (
            "device.manufacturer".to_string(),
            device.text("manufacturer").to_string(),
        ),
        (
            "device.model.name".to_string(),
            device.text("model").to_string(),
        ),
        (
            "device.firmware.version".to_string(),
            device.text("buildNumber").to_string(),
        ),
        (
            "os.name".to_string(),
            platform.operating_system(said_system),
        ),
        (
            "os.version".to_string(),
            device.text("osVersion").to_string(),
        ),
        ("host.ip".to_string(), addresses(device.text("ipAddresses"))),
        (
            "host.mac".to_string(),
            normalize_mac(mac).map_or_else(
                || mac.to_string(),
                |mac| mac.to_uppercase().replace(':', "-"),
            ),
        ),
        (
            "device.type".to_string(),
            only_if(device.flag("isKioskMode") == Some(true), "kiosk"),
        ),
        (
            format!("{namespace}.device.id"),
            device.provider_device_id.clone(),
        ),
        (
            format!("{namespace}.device.name"),
            device.text("deviceName").to_string(),
        ),
        (format!("{namespace}.group"), group.to_string()),
        (
            "android.os.security_patch".to_string(),
            only_if(
                platform == super::device::Platform::Android,
                device.text("securityPatchLevel"),
            ),
        ),
    ]
    .into_iter()
    .filter_map(|(key, value)| {
        let value = substring_utf16(value.trim(), 256).to_string();
        (!value.is_empty()).then_some((key, value))
    })
    .collect()
}

/// `getManagedDeviceHostDisplayName`: what the item of a device is called. The serial number stands
/// behind a name that another device has too, as in the devices' alerts (`unique_name`).
fn display_name(device: &StoredDevice, is_shared: bool) -> String {
    const MOST: usize = 100;
    let alias = device.text("alias").trim();
    if !alias.is_empty() {
        return substring_utf16(alias, MOST).to_string();
    }
    let name = host_name(device);
    let fallback = fallback_host_name(device);
    if !is_shared || fallback.is_empty() || fallback == name {
        return substring_utf16(&name, MOST).to_string();
    }
    // A long name is cut, not the number that tells the devices apart.
    let room = MOST.saturating_sub(fallback.encode_utf16().count() + 3);
    let name = substring_utf16(&name, room).trim_end();
    substring_utf16(&format!("{name} ({fallback})"), MOST).to_string()
}

/// `mergeManagedDeviceHostAttributes`: the host's attributes with what the service says now,
/// and which of them are OneUptime's; `None` when nothing changes. One a person or an agent
/// wrote stays as it is.
fn merge_attributes(
    current: &Map<String, Value>,
    desired: &BTreeMap<String, String>,
    written: &BTreeMap<String, String>,
) -> Option<(Map<String, Value>, BTreeMap<String, String>)> {
    let mut next = current.clone();
    let mut ours = BTreeMap::new();
    let mut is_changed = false;
    for (key, value) in desired {
        let held = current.get(key).filter(|held| !held.is_null());
        let is_ours = match held.map(|held| held.as_str()) {
            None | Some(Some("")) => true,
            Some(held) => held.is_some() && held == written.get(key).map(String::as_str),
        };
        if !is_ours {
            continue;
        }
        ours.insert(key.clone(), value.clone());
        if held.and_then(Value::as_str) != Some(value.as_str()) {
            next.insert(key.clone(), json!(value));
            is_changed = true;
        }
    }
    for (key, value) in written
        .iter()
        .filter(|(key, _)| !desired.contains_key(*key))
    {
        if current.get(key).and_then(Value::as_str) == Some(value.as_str()) {
            next.remove(key);
            is_changed = true;
        }
    }
    is_changed.then_some((next, ours))
}

/// `isImportOnlyHost`: a host made for the device that holds nothing but what OneUptime wrote, and
/// that telemetry does not report.
fn is_import_only(item: &Item, device: &StoredDevice, written: &Written) -> bool {
    device.inventory_match.as_deref() == Some(HostMatch::Created.as_str())
        && device.inventory_item_id == Some(item.id)
        && item.is_of(device)
        && !item.is_written_on
        && !item.is_reported
        && item.attributes.iter().all(|(key, value)| {
            value.as_str().is_some() && value.as_str() == written.attributes.get(key).map(|v| &**v)
        })
}

/// The host a device is given (`ManagedDeviceHostChoice`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    how: HostMatch,
    item_id: Option<Uuid>,
    /// The host it had and no longer is, and whether nothing is lost with it.
    release: Option<(Uuid, bool)>,
}

/// `chooseManagedDeviceHost`.
fn choose_host(
    device: &StoredDevice,
    written: &Written,
    current: Option<&Item>,
    by_name: Option<&Item>,
    by_serial: &[&Item],
    held_by_others: &HashSet<Uuid>,
) -> Choice {
    let named = by_name.filter(|item| !held_by_others.contains(&item.id));
    let is_own_made = named.is_some_and(|item| is_import_only(item, device, written));
    let mut choice = match named {
        Some(item) if !is_own_made => Choice {
            how: HostMatch::Name,
            item_id: Some(item.id),
            release: None,
        },
        _ => {
            let mut free: Vec<Uuid> = Vec::new();
            for item in by_serial {
                let is_taken = held_by_others.contains(&item.id)
                    || named.is_some_and(|named| named.id == item.id)
                    || free.contains(&item.id);
                if !is_taken {
                    free.push(item.id);
                }
            }
            // Two hosts with the serial number are no answer.
            match free.as_slice() {
                [id] => Choice {
                    how: HostMatch::SerialNumber,
                    item_id: Some(*id),
                    release: None,
                },
                _ => Choice {
                    how: HostMatch::Created,
                    item_id: named.map(|item| item.id),
                    release: None,
                },
            }
        }
    };
    choice.release = current
        .filter(|current| Some(current.id) != choice.item_id)
        .map(|current| (current.id, is_import_only(current, device, written)));
    choice
}

/// Reads the items `which` holds of. Telemetry reports a host too when it showed it in the last
/// thirty days, as long as a silent one stays: a device's check-in moves `lastSeenAt` alone.
fn select_items(which: &str) -> String {
    format!(
        r#"SELECT i."_id", i."entityKey", i."source", i."resourceType", i."resourceId",
                  i."displayName", i."descriptiveAttributes", i."isArchived", i."lastSeenAt",
                  {IS_ARCHIVED_BY_ONEUPTIME_SQL} AS "isArchivedByOneUptime",
                  i."autoArchivedAt" IS NOT NULL AS "wasArchivedByOneUptime",
                  COALESCE(i."coarseLastSeenAt" > now() - interval '30 days', FALSE) AS "isReported",
                  {written} AS "isWrittenOn"
           FROM "InventoryItem" AS i WHERE {which}"#,
        written = written_by_a_person_sql("i"),
    )
}

fn read_item(row: &sqlx::postgres::PgRow) -> Result<Item, sqlx::Error> {
    let text = |column: &str| -> Result<String, sqlx::Error> {
        Ok(row
            .try_get::<Option<String>, _>(column)?
            .unwrap_or_default())
    };
    let attributes: Option<Value> = row.try_get("descriptiveAttributes")?;
    Ok(Item {
        id: row.try_get("_id")?,
        entity_key: text("entityKey")?,
        source: text("source")?,
        resource_type: text("resourceType")?,
        resource_id: row.try_get("resourceId")?,
        display_name: text("displayName")?,
        attributes: match attributes {
            Some(Value::Object(attributes)) => attributes,
            _ => Map::new(),
        },
        is_written_on: row.try_get("isWrittenOn")?,
        is_reported: row.try_get("isReported")?,
        is_archived: row.try_get("isArchived")?,
        is_archived_by_oneuptime: row.try_get("isArchivedByOneUptime")?,
        was_archived_by_oneuptime: row.try_get("wasArchivedByOneUptime")?,
        last_seen_at: row.try_get("lastSeenAt")?,
    })
}

async fn items_by_id(pool: &PgPool, ids: &[Uuid]) -> Result<Vec<Item>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = select_items(r#"i."_id" = ANY($1) AND i."deletedAt" IS NULL"#);
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ids)
        .fetch_all(pool)
        .await?
        .iter()
        .map(read_item)
        .collect()
}

/// What recording the hosts did (`ManagedDeviceInventoryOutcome`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostsOutcome {
    /// The devices whose host something else told of.
    pub matched: usize,
    /// The hosts made.
    pub created: usize,
    /// The hosts let go.
    pub released: usize,
}

/// `ManagedDeviceInventory.record`: every device's host found or made, and what the service
/// says written on it. A connection that is deleted while its devices are worked on gets no
/// more hosts.
pub async fn record_hosts(
    pool: &PgPool,
    owner: Owner,
    provider: Provider,
    devices: &[StoredDevice],
    now: DateTime<Utc>,
) -> Result<HostsOutcome, sqlx::Error> {
    let mut outcome = HostsOutcome::default();
    let shared = shared_names(devices);
    for page in devices.chunks(PAGE) {
        let is_there: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "DeviceManagementConnection"
                              WHERE "_id" = $1 AND "deletedAt" IS NULL)"#,
        )
        .bind(owner.connection_id)
        .fetch_one(pool)
        .await?;
        if !is_there {
            break;
        }
        record_page(pool, owner, provider, page, &shared, now, &mut outcome).await?;
    }
    Ok(outcome)
}

/// The hosts a page of devices may be.
struct Hosts {
    by_id: HashMap<Uuid, Item>,
    by_key: HashMap<String, Uuid>,
    /// The hosts with a serial number: the number, and the host.
    by_serial: Vec<(String, Uuid)>,
    /// Which device holds a host.
    holders: HashMap<Uuid, Holder>,
}

/// The device that a host is.
#[derive(Debug, Clone, Copy)]
struct Holder {
    device: Uuid,
    /// Whether its device manager lists it still.
    is_in_service: bool,
}

impl Hosts {
    /// The device that has the host `key` names, unless it is `device`.
    fn holder_of(&self, key: &str, device: Uuid) -> Option<Holder> {
        let holder = self.holders.get(&self.named(key)?.id)?;
        (holder.device != device).then_some(*holder)
    }

    async fn find(
        pool: &PgPool,
        owner: Owner,
        devices: &[StoredDevice],
        keys: Vec<String>,
    ) -> Result<Self, sqlx::Error> {
        let sql = select_items(
            r#"i."projectId" = $1 AND i."entityType" = 'host' AND i."deletedAt" IS NULL
               AND i."entityKey" = ANY($2::text[])"#,
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(owner.project_id)
            .bind(&keys)
            .fetch_all(pool)
            .await?;
        let mut by_id: HashMap<Uuid, Item> = HashMap::new();
        let mut by_key = HashMap::new();
        for row in &rows {
            let item = read_item(row)?;
            by_key.insert(item.entity_key.clone(), item.id);
            by_id.insert(item.id, item);
        }
        let serials: Vec<String> = devices
            .iter()
            .filter(|device| device.removed_at.is_none())
            .filter_map(|device| usable_serial(device.text("serialNumber")))
            .collect();
        // `FIND_HOSTS_BY_SERIAL_NUMBER_SQL`: by the number a host reports, or named by it.
        let rows = sqlx::query(
            r#"SELECT ii."_id",
                 lower(btrim(ii."descriptiveAttributes" ->> 'host.serial_number')) AS "serial",
                 lower(btrim(ii."identifyingAttributes" ->> 'host.name')) AS "hostName"
               FROM "InventoryItem" AS ii
               WHERE ii."projectId" = $1 AND ii."entityType" = 'host' AND ii."deletedAt" IS NULL
                 AND (lower(btrim(ii."descriptiveAttributes" ->> 'host.serial_number')) = ANY($2::text[])
                   OR lower(btrim(ii."identifyingAttributes" ->> 'host.name')) = ANY($2::text[]))
               LIMIT $3"#,
        )
        .bind(owner.project_id)
        .bind(&serials)
        .bind(i64::try_from(serials.len() * 2 + 10).unwrap_or(i64::MAX))
        .fetch_all(pool)
        .await?;
        let mut by_serial = Vec::new();
        for row in &rows {
            let id: Uuid = row.try_get("_id")?;
            for column in ["serial", "hostName"] {
                if let Some(serial) = row.try_get::<Option<String>, _>(column)? {
                    by_serial.push((serial, id));
                }
            }
        }
        let unread: HashSet<Uuid> = devices
            .iter()
            .filter_map(|device| device.inventory_item_id)
            .chain(by_serial.iter().map(|(_, id)| *id))
            .filter(|id| !by_id.contains_key(id))
            .collect();
        let unread: Vec<Uuid> = unread.into_iter().collect();
        for item in items_by_id(pool, &unread).await? {
            by_id.insert(item.id, item);
        }
        let ids: Vec<Uuid> = by_id.keys().copied().collect();
        let holders: Vec<(Uuid, Uuid, bool)> = sqlx::query_as(
            r#"SELECT "inventoryItemId", "_id", "removedAt" IS NULL FROM "ManagedDevice"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "inventoryItemId" = ANY($2)"#,
        )
        .bind(owner.project_id)
        .bind(&ids)
        .fetch_all(pool)
        .await?;
        Ok(Self {
            by_id,
            by_key,
            by_serial,
            holders: holders
                .into_iter()
                .map(|(item, device, is_in_service)| {
                    let holder = Holder {
                        device,
                        is_in_service,
                    };
                    (item, holder)
                })
                .collect(),
        })
    }

    fn named(&self, key: &str) -> Option<&Item> {
        self.by_id.get(self.by_key.get(key)?)
    }

    fn held_by_others(&self, device: Uuid) -> HashSet<Uuid> {
        self.holders
            .iter()
            .filter(|(_, holder)| holder.device != device)
            .map(|(item, _)| *item)
            .collect()
    }
}

async fn record_page(
    pool: &PgPool,
    owner: Owner,
    provider: Provider,
    devices: &[StoredDevice],
    shared: &HashSet<String>,
    now: DateTime<Utc>,
    outcome: &mut HostsOutcome,
) -> Result<(), sqlx::Error> {
    let project = owner.project_id.to_string();
    let key_of = |name: &str| key_for_host(&project, &canonical(name));
    let keys: Vec<String> = devices
        .iter()
        .filter(|device| device.removed_at.is_none())
        .flat_map(|device| {
            [
                key_of(&unique_host_name(device, shared)),
                key_of(&fallback_host_name(device)),
            ]
        })
        .collect();
    let mut hosts = Hosts::find(pool, owner, devices, keys).await?;
    for device in devices {
        let recorded = if device.removed_at.is_some() {
            archive_removed(pool, device, &hosts, now).await
        } else {
            record_device(
                pool, owner, provider, device, shared, &key_of, &mut hosts, now,
            )
            .await
            .map(|(how, is_new, is_released)| {
                outcome.matched += usize::from(how != HostMatch::Created);
                outcome.created += usize::from(is_new);
                outcome.released += usize::from(is_released);
            })
        };
        if let Err(error) = recorded {
            tracing::error!(
                "Managed device {}: its host in Inventory could not be recorded; the next read tries again: {error}",
                device.id
            );
        }
    }
    Ok(())
}

/// `recordRemoved`: the host of a device that is gone, archived once.
async fn archive_removed(
    pool: &PgPool,
    device: &StoredDevice,
    hosts: &Hosts,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    if device.is_item_archived_on_removal {
        return Ok(());
    }
    let Some(item) = device.inventory_item_id.and_then(|id| hosts.by_id.get(&id)) else {
        return Ok(());
    };
    if item.is_archived {
        // A person archived it: it is theirs to bring back.
        return Ok(());
    }
    sqlx::query(
        r#"WITH archived AS (
             UPDATE "InventoryItem"
             SET "isArchived" = true, "archivedAt" = $3, "autoArchivedAt" = $3, "updatedAt" = now()
             WHERE "_id" = $2
           )
           UPDATE "ManagedDevice" SET "isInventoryItemArchivedOnRemoval" = true, "updatedAt" = now()
           WHERE "_id" = $1"#,
    )
    .bind(device.id)
    .bind(item.id)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// One device's host: how it was found, whether it was made, and whether another was let go.
#[allow(clippy::too_many_arguments)]
async fn record_device(
    pool: &PgPool,
    owner: Owner,
    provider: Provider,
    device: &StoredDevice,
    shared: &HashSet<String>,
    key_of: &(dyn Fn(&str) -> String + Send + Sync),
    hosts: &mut Hosts,
    now: DateTime<Utc>,
) -> Result<(HostMatch, bool, bool), sqlx::Error> {
    let held_by_others = hosts.held_by_others(device.id);
    let mut is_shared = shared.contains(&canonical(&host_name(device)));
    let mut name = unique_host_name(device, shared);
    let mut key = key_of(&name);
    let fallback = fallback_host_name(device);
    if let Some(holder) = hosts
        .holder_of(&key, device.id)
        .filter(|_| !fallback.is_empty() && canonical(&fallback) != canonical(&name))
    {
        // The item of a device that left goes by its name still, and is archived.
        is_shared |= holder.is_in_service;
        key = key_of(&fallback);
        name = fallback;
    }
    let written = Written::read(device.inventory_attributes.as_ref());
    let serial = usable_serial(device.text("serialNumber"));
    let by_serial: Vec<&Item> = hosts
        .by_serial
        .iter()
        .filter(|(number, _)| Some(number) == serial.as_ref())
        .filter_map(|(_, id)| hosts.by_id.get(id))
        .collect();
    let choice = choose_host(
        device,
        &written,
        device.inventory_item_id.and_then(|id| hosts.by_id.get(&id)),
        hosts.named(&key),
        &by_serial,
        &held_by_others,
    );
    if let Some((id, delete_it)) = choice.release {
        if let Some(item) = hosts.by_id.get(&id) {
            release_host(pool, item, device, delete_it).await?;
        }
    }
    let item = choice.item_id.and_then(|id| hosts.by_id.get(&id));
    let desired = host_attributes(device, provider);
    let shown = display_name(device, is_shared);
    let (item_id, written_now) = match item {
        None => {
            if name.is_empty() {
                return Ok((choice.how, false, choice.release.is_some()));
            }
            let id = create_host(pool, owner, device, &key, &name, &shown, &desired, now).await?;
            let written = Written {
                attributes: desired,
                display_name: shown,
            };
            (id, written)
        }
        Some(item) => {
            let before = item.written(&written);
            let written = update_host(pool, device, item, &desired, &before, shown).await?;
            (item.id, written)
        }
    };
    let is_new = item.is_none();
    let holder = Holder {
        device: device.id,
        is_in_service: true,
    };
    hosts.holders.insert(item_id, holder);
    let is_unchanged = device.inventory_item_id == Some(item_id)
        && device.inventory_match.as_deref() == Some(choice.how.as_str())
        && written_now == written
        && !device.is_item_archived_on_removal;
    if !is_unchanged {
        sqlx::query(
            r#"UPDATE "ManagedDevice"
               SET "inventoryItemId" = $2, "inventoryMatch" = $3, "inventoryAttributes" = $4,
                   "isInventoryItemArchivedOnRemoval" = false, "updatedAt" = now()
               WHERE "_id" = $1"#,
        )
        .bind(device.id)
        .bind(item_id)
        .bind(choice.how.as_str())
        .bind(written_now.to_json())
        .execute(pool)
        .await?;
    }
    Ok((choice.how, is_new, choice.release.is_some()))
}

/// The host made for a device.
#[allow(clippy::too_many_arguments)]
async fn create_host(
    pool: &PgPool,
    owner: Owner,
    device: &StoredDevice,
    key: &str,
    name: &str,
    shown: &str,
    attributes: &BTreeMap<String, String>,
    now: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "InventoryItem" (
             "projectId", "version", "entityType", "entityKey", "source", "displayName",
             "identifyingAttributes", "descriptiveAttributes", "resourceType", "resourceId",
             "firstSeenAt", "lastSeenAt", "createdByActorType")
           VALUES ($1, 1, 'host', $2, 'inventory', $3, $4, $5, $6, $7, $8, $9, 'System')
           RETURNING "_id""#,
    )
    .bind(owner.project_id)
    .bind(key)
    .bind(shown)
    .bind(json!({ "host.name": canonical(name) }))
    .bind(json!(attributes))
    .bind(RESOURCE_TYPE)
    .bind(device.id)
    .bind(device.provisioned_at().unwrap_or(now))
    .bind(device.last_check_in_at)
    .fetch_one(pool)
    .await
}

/// The device's host with what the service says now, and what of it is OneUptime's
/// (`writeHost`).
async fn update_host(
    pool: &PgPool,
    device: &StoredDevice,
    item: &Item,
    desired: &BTreeMap<String, String>,
    written: &Written,
    shown: String,
) -> Result<Written, sqlx::Error> {
    let merged = merge_attributes(&item.attributes, desired, &written.attributes);
    let current_name = item.display_name.trim();
    // A name a person gave the host stays.
    let is_default_name = current_name.is_empty()
        || current_name == written.display_name
        || canonical(current_name) == canonical(&host_name(device));
    let next_name = (is_default_name && current_name != shown).then(|| shown.clone());
    let last_seen = device.last_check_in_at.filter(|at| {
        item.last_seen_at
            .is_none_or(|held| *at - held >= last_seen_bump())
    });
    let is_back =
        item.is_archived && (device.is_item_archived_on_removal || item.is_archived_by_oneuptime);
    let is_changed = item.source != "inventory"
        || !item.is_of(device)
        || merged.is_some()
        || next_name.is_some()
        || last_seen.is_some()
        || is_back
        || item.was_archived_by_oneuptime;
    if is_changed {
        sqlx::query(
            r#"UPDATE "InventoryItem"
               SET "source" = 'inventory', "resourceType" = $2, "resourceId" = $3,
                   "descriptiveAttributes" = COALESCE($4, "descriptiveAttributes"),
                   "displayName" = COALESCE($5, "displayName"),
                   "lastSeenAt" = COALESCE($6, "lastSeenAt"),
                   "isArchived" = CASE WHEN $7 THEN false ELSE "isArchived" END,
                   "archivedAt" = CASE WHEN $7 THEN NULL ELSE "archivedAt" END,
                   "autoArchivedAt" = NULL, "updatedAt" = now()
               WHERE "_id" = $1"#,
        )
        .bind(item.id)
        .bind(RESOURCE_TYPE)
        .bind(device.id)
        .bind(merged.as_ref().map(|(next, _)| Value::Object(next.clone())))
        .bind(next_name)
        .bind(last_seen)
        .bind(is_back)
        .execute(pool)
        .await?;
    }
    let attributes = match merged {
        Some((_, ours)) => ours,
        // `stillOurs`.
        None => desired
            .iter()
            .filter(|(key, value)| {
                let held = item.attributes.get(*key).and_then(Value::as_str);
                held == Some(value.as_str())
                    || held == written.attributes.get(*key).map(String::as_str)
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    };
    Ok(Written {
        attributes,
        display_name: if is_default_name || current_name == shown {
            shown
        } else {
            written.display_name.clone()
        },
    })
}

/// `releaseHost`: a host a device no longer is. One that holds only what OneUptime wrote for the
/// device is deleted. One that people wrote on and telemetry does not report is kept for them: it
/// copies no record any more, as that of any other record that is gone
/// (`infra_jobs::inventory_items`), and is archived, once. Another goes back to what telemetry says.
async fn release_host(
    pool: &PgPool,
    item: &Item,
    device: &StoredDevice,
    delete_it: bool,
) -> Result<(), sqlx::Error> {
    let mut is_written_on = item.is_written_on;
    if delete_it {
        let sql = format!(
            r#"DELETE FROM "InventoryItem" AS i
               WHERE i."_id" = $1 AND i."resourceType" = $2 AND NOT {}"#,
            written_by_a_person_sql("i")
        );
        let deleted = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(item.id)
            .bind(RESOURCE_TYPE)
            .execute(pool)
            .await?;
        if deleted.rows_affected() > 0 {
            return Ok(());
        }
        // Somebody wrote on it since it was read.
        is_written_on = true;
    }
    let is_kept = is_written_on && !item.is_reported;
    let was_archived = device.is_item_archived_on_removal || item.was_archived_by_oneuptime;
    let archives = is_kept && !item.is_archived && !was_archived;
    let mut attributes = item.attributes.clone();
    for namespace in NAMESPACES {
        for key in ["device.id", "device.name", "group"] {
            attributes.remove(&format!("{namespace}.{key}"));
        }
    }
    // An earlier version left it to the device to say that OneUptime archived the item.
    sqlx::query(
        r#"UPDATE "InventoryItem"
           SET "source" = CASE WHEN $3 THEN 'inventory' ELSE 'discovered' END,
               "resourceType" = NULL, "resourceId" = NULL, "descriptiveAttributes" = $2,
               "coarseLastSeenAt" = CASE WHEN $3 THEN "coarseLastSeenAt"
                                         ELSE COALESCE("lastSeenAt", "coarseLastSeenAt") END,
               "isArchived" = "isArchived" OR $4,
               "archivedAt" = CASE WHEN $4 THEN now() ELSE "archivedAt" END,
               "autoArchivedAt" = CASE WHEN $4 THEN now()
                                       WHEN $5 THEN COALESCE("autoArchivedAt", "archivedAt", now())
                                  END,
               "updatedAt" = now()
           WHERE "_id" = $1"#,
    )
    .bind(item.id)
    .bind(Value::Object(attributes))
    .bind(is_kept)
    .bind(archives)
    .bind(was_archived)
    .execute(pool)
    .await?;
    Ok(())
}

/// `releaseDevices`: the hosts of devices that are deleted, let go. Answers those devices whose
/// host could not be: once a device is gone, nothing says which host was its own.
pub async fn release_devices(
    pool: &PgPool,
    devices: &[&StoredDevice],
) -> Result<Vec<Uuid>, sqlx::Error> {
    let ids: Vec<Uuid> = devices
        .iter()
        .filter_map(|device| device.inventory_item_id)
        .collect();
    let items = items_by_id(pool, &ids).await?;
    let mut kept = Vec::new();
    for item in &items {
        let Some(device) = devices
            .iter()
            .find(|device| device.inventory_item_id == Some(item.id) && item.is_of(device))
        else {
            continue;
        };
        let written = Written::read(device.inventory_attributes.as_ref());
        let delete_it = is_import_only(item, device, &written);
        if let Err(error) = release_host(pool, item, device, delete_it).await {
            tracing::error!(
                "Managed device {}: its host in Inventory could not be let go: {error}",
                device.id
            );
            kept.push(device.id);
        }
    }
    Ok(kept)
}

/// `releaseConnection`: lets go of the hosts of all of a connection's devices, before the
/// devices are deleted with it. Fails when one could not be.
pub async fn release_connection(pool: &PgPool, owner: Owner) -> Result<(), String> {
    let unread = |error: sqlx::Error| error.to_string();
    let devices = super::sync::load_devices(pool, owner).await;
    let devices = devices.map_err(unread)?;
    let hosts: Vec<&StoredDevice> = devices
        .iter()
        .filter(|device| device.inventory_item_id.is_some())
        .collect();
    for page in hosts.chunks(PAGE) {
        let kept = release_devices(pool, page).await.map_err(unread)?;
        if !kept.is_empty() {
            return Err(format!("{} of them could not be written", kept.len()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::sync::load_devices;
    use super::*;
    use ou_db_pg::testing::Outage;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn device(number: u128) -> StoredDevice {
        StoredDevice {
            id: Uuid::from_u128(number),
            provider_device_id: format!("d{number}"),
            columns: json!({
                "deviceName": "Till 1", "serialNumber": "S1", "platform": "android",
                "macAddress": "aa:bb:cc:00:00:01", "ipAddresses": "10.0.0.1, 10.0.0.1, 10.0.0.2",
                "isKioskMode": true, "groupName": "Stores", "groupPath": "All/Stores",
                "securityPatchLevel": "2026-11-05"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            ..StoredDevice::default()
        }
    }

    fn item(number: u128) -> Item {
        Item {
            id: Uuid::from_u128(number),
            ..Item::default()
        }
    }

    fn texts(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn a_host_carries_what_the_service_says_under_every_machine_s_keys() {
        let attributes = host_attributes(&device(1), Provider::Soti);
        assert_eq!(
            attributes,
            texts(&[
                ("host.serial_number", "S1"),
                ("os.name", "Android"),
                ("host.ip", "10.0.0.1, 10.0.0.2"),
                ("host.mac", "AA-BB-CC-00-00-01"),
                ("device.type", "kiosk"),
                ("soti.device.id", "d1"),
                ("soti.device.name", "Till 1"),
                ("soti.group", "All/Stores"),
                ("android.os.security_patch", "2026-11-05"),
            ])
        );
    }

    #[test]
    fn what_a_person_wrote_on_the_host_stays() {
        let current = json!({ "os.version": "13", "owner": "Ana", "device.model.name": "Typed" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let desired = texts(&[("os.version", "14"), ("device.model.name", "SM-T510")]);
        let written = texts(&[("os.version", "13"), ("os.name", "Android")]);
        let merged = merge_attributes(&current, &desired, &written);
        assert_eq!(
            merged.as_ref().map(|(next, _)| Value::Object(next.clone())),
            Some(json!({ "os.version": "14", "owner": "Ana", "device.model.name": "Typed" }))
        );
        assert_eq!(
            merged.map(|(_, ours)| ours),
            Some(texts(&[("os.version", "14")]))
        );
        // What the service no longer says goes, if it is still what OneUptime wrote.
        let merged = merge_attributes(&current, &BTreeMap::new(), &texts(&[("os.version", "13")]));
        assert_eq!(
            merged.map(|(next, _)| next.contains_key("os.version")),
            Some(false)
        );
        assert_eq!(
            merge_attributes(&current, &BTreeMap::new(), &BTreeMap::new()),
            None
        );
    }

    #[test]
    fn a_host_is_chosen_by_name_then_by_serial_number_then_made() {
        let device = device(1);
        let none = HashSet::new();
        let written = Written::default();
        let choose = |by_name: Option<&Item>, by_serial: &[&Item], taken: &HashSet<Uuid>| {
            let choice = choose_host(&device, &written, None, by_name, by_serial, taken);
            (choice.how, choice.item_id)
        };
        let (named, numbered, other) = (item(10), item(11), item(12));
        assert_eq!(
            choose(Some(&named), &[&numbered], &none),
            (HostMatch::Name, Some(named.id))
        );
        assert_eq!(
            choose(None, &[&numbered, &numbered], &none),
            (HostMatch::SerialNumber, Some(numbered.id))
        );
        assert_eq!(
            choose(None, &[&numbered, &other], &none),
            (HostMatch::Created, None)
        );
        // Another device is that host already.
        let taken = HashSet::from([named.id, numbered.id]);
        assert_eq!(
            choose(Some(&named), &[&numbered], &taken),
            (HostMatch::Created, None)
        );
    }

    #[test]
    fn a_host_made_for_the_device_gives_way_to_the_real_one() {
        let mut made = item(10);
        made.resource_type = RESOURCE_TYPE.to_string();
        made.resource_id = Some(Uuid::from_u128(1));
        made.attributes = json!({ "os.name": "Android" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let mut device = device(1);
        device.inventory_item_id = Some(made.id);
        device.inventory_match = Some("created".to_string());
        let written = Written {
            attributes: texts(&[("os.name", "Android")]),
            display_name: String::new(),
        };
        let reported = item(11);
        let choose = |made: &Item| {
            choose_host(
                &device,
                &written,
                Some(made),
                Some(made),
                &[&reported],
                &HashSet::new(),
            )
        };
        assert_eq!(
            choose(&made),
            Choice {
                how: HostMatch::SerialNumber,
                item_id: Some(reported.id),
                release: Some((made.id, true)),
            }
        );
        // One a person added to is not given up: it is the device's host by its name.
        made.is_written_on = true;
        assert_eq!(
            choose(&made),
            Choice {
                how: HostMatch::Name,
                item_id: Some(made.id),
                release: None,
            }
        );
    }

    #[tokio::test]
    async fn device_management_hosts_pg_update_and_release_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let item_delete = Uuid::new_v4();
        let item_keep = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'MdmHosts', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("mdm-h-{pid}"))
        .execute(&pool)
        .await?;

        let mut dev1 = device(101);
        dev1.inventory_item_id = Some(item_delete);
        dev1.inventory_match = Some("created".to_string());
        dev1.is_item_archived_on_removal = true;
        dev1.last_check_in_at = Some(Utc::now());

        let mut dev2 = device(102);
        dev2.inventory_item_id = Some(item_keep);
        dev2.inventory_match = Some("serialNumber".to_string());

        for (iid, dev_id, name, src, attrs) in [
            (
                item_delete,
                dev1.id,
                "Till 1",
                "inventory",
                json!({"os.name": "Android"}),
            ),
            (
                item_keep,
                dev2.id,
                "Custom Host",
                "inventory",
                json!({"esper.device.id": "d102", "host.arch": "arm64"}),
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "InventoryItem" ("_id", "projectId", "entityType", "entityKey", "displayName", "source", "resourceType", "resourceId", "descriptiveAttributes", "isArchived", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, 'host', $3, $4, $5, $6, $7, $8, FALSE, 1, NOW(), NOW())"#,
            )
            .bind(iid)
            .bind(pid)
            .bind(format!("id-{iid}"))
            .bind(name)
            .bind(src)
            .bind(RESOURCE_TYPE)
            .bind(dev_id)
            .bind(attrs)
            .execute(&pool)
            .await?;
        }

        // Exercise customFields variants (Null, empty string, empty array, non-empty array/number) in read_item
        let item_cf = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "InventoryItem" (
                   "_id", "projectId", "entityType", "entityKey", "displayName", "source",
                   "resourceType", "resourceId", "descriptiveAttributes", "customFields",
                   "isArchived", "version", "createdAt", "updatedAt"
               ) VALUES ($1, $2, 'host', $3, 'CF Host', 'inventory', $4, $5, '{}'::jsonb, $6, FALSE, 1, NOW(), NOW())"#,
        )
        .bind(item_cf)
        .bind(pid)
        .bind(format!("id-{item_cf}"))
        .bind(RESOURCE_TYPE)
        .bind(dev1.id)
        .bind(json!({"a": null, "b": "", "c": [], "d": ["x"], "e": 42}))
        .execute(&pool)
        .await?;
        let cf_items = items_by_id(&pool, &[item_cf]).await?;
        assert!(cf_items[0].is_written_on);
        assert!(items_by_id(&pool, &[]).await?.is_empty());

        let items = items_by_id(&pool, &[item_delete, item_keep]).await?;
        assert_eq!(items.len(), 2);

        // Exercise update_host on item_delete (updates attributes & lastSeenAt)
        let loaded_item1 = items
            .iter()
            .find(|i| i.id == item_delete)
            .ok_or("missing item1")?;
        let desired = BTreeMap::from([("os.name".to_string(), "Android 14".to_string())]);
        let written = update_host(
            &pool,
            &dev1,
            loaded_item1,
            &desired,
            &Written::default(),
            "Till 1 Updated".to_string(),
        )
        .await?;
        assert_eq!(written.display_name, "Till 1 Updated");
        dev1.inventory_attributes = Some(written.to_json());

        // A device whose host cannot be let go is named.
        let outage = Outage::of_writes(&pool, &["InventoryItem"]).await?;
        let mut kept = release_devices(&pool, &[&dev1, &dev2]).await?;
        kept.sort_unstable();
        let mut both = [dev1.id, dev2.id];
        both.sort_unstable();
        assert_eq!(kept, both);
        outage.end(&pool).await?;

        // Exercise release_devices (reverts to discovered) and release_host(delete_it=true)
        assert!(release_devices(&pool, &[&dev1, &dev2]).await?.is_empty());
        let remaining = items_by_id(&pool, &[item_delete, item_keep]).await?;
        assert!(remaining
            .iter()
            .any(|i| i.id == item_keep && i.source == "discovered"));
        if let Some(to_del) = remaining.iter().find(|i| i.id == item_delete) {
            release_host(&pool, to_del, &dev1, true).await?;
        }
        Ok(())
    }

    /// A connection to a device manager, and the items of its devices.
    struct Fleet {
        pool: PgPool,
        owner: Owner,
    }

    impl Fleet {
        async fn connect(pool: PgPool) -> TestResult<Self> {
            let project_id: Uuid = sqlx::query_scalar(
                r#"INSERT INTO "Project" ("name", "slug", "version") VALUES ('Stores', 'stores', 1)
                   RETURNING "_id""#,
            )
            .fetch_one(&pool)
            .await?;
            Self::connect_to(pool, project_id).await
        }

        /// One more device manager of the project.
        async fn connect_to(pool: PgPool, project_id: Uuid) -> TestResult<Self> {
            let connection_id: Uuid = sqlx::query_scalar(
                r#"INSERT INTO "DeviceManagementConnection"
                     ("projectId", "version", "name", "provider", "secrets")
                   VALUES ($1, 1, 'Esper', 'esper', 'sealed') RETURNING "_id""#,
            )
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
            let owner = Owner {
                project_id,
                connection_id,
            };
            Ok(Self { pool, owner })
        }

        /// Enrols a device that runs `version` of Android.
        async fn enroll(&self, name: &str, version: &str) -> TestResult {
            sqlx::query(
                r#"INSERT INTO "ManagedDevice" ("projectId", "connectionId", "version",
                     "providerDeviceId", "deviceName", "platform", "osVersion", "lastCheckInAt")
                   VALUES ($1, $2, 1, gen_random_uuid()::text, $3, 'android', $4, now())"#,
            )
            .bind(self.owner.project_id)
            .bind(self.owner.connection_id)
            .bind(name)
            .bind(version)
            .execute(&self.pool)
            .await?;
            self.read().await
        }

        /// Enrols a phone that nobody renamed.
        async fn enroll_iphone(&self, serial: &'static str) -> TestResult {
            sqlx::query(
                r#"INSERT INTO "ManagedDevice" ("projectId", "connectionId", "version",
                     "providerDeviceId", "deviceName", "serialNumber", "platform", "lastCheckInAt")
                   VALUES ($1, $2, 1, gen_random_uuid()::text, 'iPhone', $3, 'ios', now())"#,
            )
            .bind(self.owner.project_id)
            .bind(self.owner.connection_id)
            .bind(serial)
            .execute(&self.pool)
            .await?;
            self.read().await
        }

        /// What the items in the list are called.
        async fn names(&self) -> Result<Vec<String>, sqlx::Error> {
            sqlx::query_scalar(
                r#"SELECT "displayName" FROM "InventoryItem" WHERE NOT "isArchived"
                   ORDER BY "displayName" COLLATE "C""#,
            )
            .fetch_all(&self.pool)
            .await
        }

        /// A read of the connection, as far as the items go.
        async fn read(&self) -> TestResult {
            let devices = load_devices(&self.pool, self.owner).await?;
            let now = Utc::now();
            record_hosts(&self.pool, self.owner, Provider::Esper, &devices, now).await?;
            Ok(())
        }

        /// Runs `sql` on the item or the device `name`.
        async fn change(&self, sql: &'static str, name: &str) -> TestResult {
            let changed = sqlx::query(sql).bind(name).execute(&self.pool).await?;
            assert_eq!(changed.rows_affected(), 1, "{name}");
            Ok(())
        }

        /// Somebody enters the asset tag `A-<name>` on the item `name`.
        async fn tag(&self, name: &str) -> TestResult {
            let sql = r#"UPDATE "InventoryItem"
                         SET "customFields" = jsonb_build_object('Asset tag', 'A-' || $1::text)
                         WHERE "displayName" = $1"#;
            self.change(sql, name).await
        }

        /// The items: the name, the source, the record, the list it is in, and the asset tag.
        async fn items(&self) -> Result<Vec<String>, sqlx::Error> {
            sqlx::query_scalar(
                r#"SELECT concat_ws(', ', "displayName", "source",
                     CASE WHEN "resourceId" IS NULL THEN 'of no device'
                          WHEN "resourceType" = 'Host' THEN 'of a host' ELSE 'of a device' END,
                     CASE WHEN "isArchived" THEN 'archived' ELSE 'listed' END,
                     "customFields" ->> 'Asset tag')
                   FROM "InventoryItem" ORDER BY "displayName""#,
            )
            .fetch_all(&self.pool)
            .await
        }
    }

    const ARCHIVE: &str = r#"UPDATE "InventoryItem"
        SET "isArchived" = true, "archivedAt" = now() - interval '1 day' WHERE "displayName" = $1"#;
    const TAKE_BACK: &str = r#"UPDATE "InventoryItem"
        SET "isArchived" = false, "archivedAt" = NULL WHERE "displayName" = $1"#;

    /// What somebody entered on a device's item outlives the device, and is the device's again
    /// when it comes back, however much later. Whether an item is archived is up to people first.
    #[tokio::test]
    async fn an_item_people_wrote_on_outlives_its_device_and_is_given_back_to_it() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let fleet = Fleet::connect(pool).await?;
        for name in ["Till 1", "Till 2", "Till 3", "Till 4"] {
            fleet.enroll(name, "13").await?;
        }
        for name in ["Till 1", "Till 3", "Till 4"] {
            fleet.tag(name).await?;
        }
        fleet.change(ARCHIVE, "Till 4").await?;

        sqlx::query(r#"UPDATE "ManagedDevice" SET "removedAt" = now() - interval '30 days'"#)
            .execute(&fleet.pool)
            .await?;
        fleet.read().await?;
        assert_eq!(
            fleet.items().await?,
            [
                "Till 1, inventory, of a device, archived, A-Till 1",
                "Till 2, inventory, of a device, archived",
                "Till 3, inventory, of a device, archived, A-Till 3",
                "Till 4, inventory, of a device, archived, A-Till 4",
            ]
        );

        // Thirty days later the devices themselves are deleted.
        fleet.change(TAKE_BACK, "Till 3").await?;
        let devices = load_devices(&fleet.pool, fleet.owner).await?;
        let gone: Vec<&StoredDevice> = devices.iter().collect();
        assert!(release_devices(&fleet.pool, &gone).await?.is_empty());
        sqlx::query(r#"DELETE FROM "ManagedDevice""#)
            .execute(&fleet.pool)
            .await?;
        let kept = [
            "Till 1, inventory, of no device, archived, A-Till 1",
            "Till 3, inventory, of no device, listed, A-Till 3",
            "Till 4, inventory, of no device, archived, A-Till 4",
        ];
        assert_eq!(fleet.items().await?, kept);

        for name in ["Till 1", "Till 4"] {
            fleet.enroll(name, "14").await?;
        }
        assert_eq!(
            fleet.items().await?,
            [
                "Till 1, inventory, of a device, listed, A-Till 1",
                kept[1],
                "Till 4, inventory, of a device, archived, A-Till 4",
            ]
        );
        let version: String = sqlx::query_scalar(
            r#"SELECT "descriptiveAttributes" ->> 'os.version' FROM "InventoryItem"
               WHERE "displayName" = 'Till 1'"#,
        )
        .fetch_one(&fleet.pool)
        .await?;
        assert_eq!(version, "14");
        Ok(())
    }

    /// A connection that is deleted takes only those items with it that nobody wrote on. One that
    /// telemetry reports too goes on without what the device manager said of it, also when telemetry
    /// says nothing else.
    #[tokio::test]
    async fn a_deleted_connection_leaves_the_items_people_wrote_on() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let fleet = Fleet::connect(pool).await?;
        for name in ["Till 1", "Till 2", "Till 3", "Till 4", "Till 5", "Till 6"] {
            fleet.enroll(name, "13").await?;
        }
        fleet.tag("Till 1").await?;
        let describe = r#"UPDATE "InventoryItem" SET "description" = 'By the front door'
                          WHERE "displayName" = $1"#;
        fleet.change(describe, "Till 2").await?;
        let link = r#"INSERT INTO "InventoryItemRelationship" ("projectId", "version",
                        "fromEntityKey", "toEntityKey", "relationshipType", "source")
                      SELECT "projectId", 1, "entityKey", 'appliance', 'hosted-on', 'manual'
                      FROM "InventoryItem" WHERE "displayName" = $1"#;
        fleet.change(link, "Till 3").await?;
        fleet.tag("Till 4").await?;
        let report = r#"UPDATE "InventoryItem"
                        SET "coarseLastSeenAt" = date_trunc('day', now()),
                            "descriptiveAttributes" = "descriptiveAttributes" || '{"host.arch":"arm64"}'
                        WHERE "displayName" = $1"#;
        fleet.change(report, "Till 4").await?;
        let name_it = r#"UPDATE "InventoryItem" SET "coarseLastSeenAt" = date_trunc('day', now())
                         WHERE "displayName" = $1"#;
        fleet.change(name_it, "Till 6").await?;

        release_connection(&fleet.pool, fleet.owner).await?;
        assert_eq!(
            fleet.items().await?,
            [
                "Till 1, inventory, of no device, archived, A-Till 1",
                "Till 2, inventory, of no device, archived",
                "Till 3, inventory, of no device, archived",
                "Till 4, discovered, of no device, listed, A-Till 4",
                "Till 6, discovered, of no device, listed",
            ]
        );
        let said: Vec<String> = sqlx::query_scalar(
            r#"SELECT jsonb_object_keys("descriptiveAttributes") FROM "InventoryItem"
               WHERE "displayName" = 'Till 4' ORDER BY 1"#,
        )
        .fetch_all(&fleet.pool)
        .await?;
        assert_eq!(said, ["host.arch", "os.name", "os.version"]);
        Ok(())
    }

    /// The item on which telemetry wrote its host over the device names the device again, and is
    /// telemetry's when the device was deleted.
    #[tokio::test]
    async fn an_update_gives_the_items_that_name_a_host_back() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let fleet = Fleet::connect(pool).await?;
        for name in ["Till 1", "Till 2", "Till 3"] {
            fleet.enroll(name, "13").await?;
        }
        let overwrite = r#"UPDATE "InventoryItem"
                           SET "resourceType" = 'Host', "resourceId" = gen_random_uuid()
                           WHERE "displayName" = $1"#;
        fleet.change(overwrite, "Till 1").await?;
        fleet.change(overwrite, "Till 2").await?;
        let delete = r#"DELETE FROM "ManagedDevice" WHERE "deviceName" = $1"#;
        fleet.change(delete, "Till 2").await?;

        let update =
            include_str!("../../../ou-db-pg/migrations/1809358560000-HandHostsBackToTelemetry.sql");
        sqlx::raw_sql(update).execute(&fleet.pool).await?;
        assert_eq!(
            fleet.items().await?,
            [
                "Till 1, inventory, of a device, listed",
                "Till 2, discovered, of a host, listed",
                "Till 3, inventory, of a device, listed",
            ]
        );
        let said: Vec<String> = sqlx::query_scalar(
            r#"SELECT jsonb_object_keys("descriptiveAttributes") FROM "InventoryItem"
               WHERE "displayName" = 'Till 2' ORDER BY 1"#,
        )
        .fetch_all(&fleet.pool)
        .await?;
        assert_eq!(said, ["os.name", "os.version"]);
        Ok(())
    }

    /// Devices of one name are told apart by the serial number behind it, whichever connection they
    /// are of, and go by the name alone once no other device has it. An alias and a name that a
    /// person gave the item stay.
    #[tokio::test]
    async fn devices_of_one_name_are_told_apart_by_their_serial_numbers() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let fleet = Fleet::connect(pool.clone()).await?;
        fleet.enroll_iphone("S1").await?;
        assert_eq!(fleet.names().await?, ["iPhone"]);
        fleet.enroll_iphone("S2").await?;
        assert_eq!(fleet.names().await?, ["iPhone (S1)", "iPhone (S2)"]);
        let other = Fleet::connect_to(pool, fleet.owner.project_id).await?;
        other.enroll_iphone("S3").await?;
        assert_eq!(
            fleet.names().await?,
            ["iPhone (S1)", "iPhone (S2)", "iPhone (S3)"]
        );

        let rename =
            r#"UPDATE "InventoryItem" SET "displayName" = 'Lobby' WHERE "displayName" = $1"#;
        fleet.change(rename, "iPhone (S2)").await?;
        let alias =
            r#"UPDATE "ManagedDevice" SET "alias" = 'Front desk' WHERE "serialNumber" = $1"#;
        fleet.change(alias, "S3").await?;
        fleet.read().await?;
        other.read().await?;
        assert_eq!(fleet.names().await?, ["Front desk", "Lobby", "iPhone (S1)"]);

        let leave = r#"UPDATE "ManagedDevice" SET "removedAt" = now() WHERE "serialNumber" = $1"#;
        fleet.change(leave, "S2").await?;
        let no_alias = r#"UPDATE "ManagedDevice" SET "alias" = NULL WHERE "serialNumber" = $1"#;
        fleet.change(no_alias, "S3").await?;
        fleet.read().await?;
        other.read().await?;
        assert_eq!(fleet.names().await?, ["iPhone", "iPhone (S3)"]);
        fleet.change(leave, "S1").await?;
        fleet.read().await?;
        other.read().await?;
        assert_eq!(fleet.names().await?, ["iPhone"]);
        Ok(())
    }

    #[test]
    fn a_long_name_is_cut_before_the_serial_number_behind_it() {
        let mut device = device(1);
        device
            .columns
            .insert("deviceName".to_string(), json!("Till ".repeat(20)));
        assert_eq!(
            display_name(&device, true),
            format!("{} (S1)", "Till ".repeat(19).trim_end())
        );
        assert_eq!(display_name(&device, false), "Till ".repeat(20).trim_end());
    }

    /// A device renamed at its device manager is another host from then on. What somebody entered
    /// on the item it was stays, also when that is as the item is let go.
    #[tokio::test]
    async fn a_device_that_becomes_another_host_leaves_what_people_wrote() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let fleet = Fleet::connect(pool).await?;
        fleet.enroll("Till 1", "13").await?;
        fleet.tag("Till 1").await?;
        let rename =
            r#"UPDATE "ManagedDevice" SET "deviceName" = 'Till 9' WHERE "deviceName" = $1"#;
        fleet.change(rename, "Till 1").await?;
        fleet.read().await?;
        let kept = "Till 1, inventory, of no device, archived, A-Till 1";
        assert_eq!(
            fleet.items().await?,
            [kept, "Till 9, inventory, of a device, listed"]
        );

        let devices = load_devices(&fleet.pool, fleet.owner).await?;
        let ids: Vec<Uuid> = devices
            .iter()
            .filter_map(|of| of.inventory_item_id)
            .collect();
        let read = items_by_id(&fleet.pool, &ids).await?;
        fleet.tag("Till 9").await?;
        release_host(&fleet.pool, &read[0], &devices[0], true).await?;
        assert_eq!(
            fleet.items().await?,
            [kept, "Till 9, inventory, of no device, archived, A-Till 9"]
        );
        Ok(())
    }
}
