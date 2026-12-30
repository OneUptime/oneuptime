use super::alert_policy_checks::{check_create, check_update};
use super::deleted_devices::delete_monitors_made_for_devices;
use super::device_values::{read_own_oids, read_own_tables};
use super::site_probe::default_probe_of_site;
use super::*;
use crate::infra_jobs::alert_policies::queue_policy_sync;
use crate::network_controller::meraki::normalize_mac;
use std::collections::BTreeMap;

// ============================================================================
// #14429 — ModelHooks for NetworkSite, NetworkDevice, NetworkAlertPolicy, Scan
// ============================================================================

/// Registers all Wave 4 `#14429` network lifecycle `ModelHooks`:
/// - `NetworkSiteHooks` (materializedPath, depth, cycle/self-parent/cross-project/type validation, subtree move)
/// - `NetworkDeviceHooks` (MAC normalization, site default probe, OID limits, monitor-backed guard, policy sync/cleanup)
/// - `MonitorSiteHooks` (the health of the site a monitor is at follows it)
/// - `NetworkAlertPolicyHooks` (template, scope and caller checks, a job that syncs a saved policy, cleanup on delete)
/// - `NetworkDiscoveryScanHooks` (target, probe, credentials and schedule checks, a changed sweep queued again)
///
/// Without a check of the plans, for tests. `register_model_hooks_with_deps` leaves these hooks out:
/// the server registers them beside it, with [`register_network_hooks_with_plans`].
#[cfg(any(test, feature = "testkit"))]
pub fn register_network_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    register_network_hooks_with_plans(registry, Arc::new(MonitorPlanCheck::off()))
}

/// [`register_network_hooks`], the alert policies' monitors held to the plans `plans` checks.
pub fn register_network_hooks_with_plans(
    registry: &mut PgHookRegistry,
    plans: Arc<MonitorPlanCheck>,
) -> Result<(), HookRegistryError> {
    registry.register("NetworkSite", Arc::new(NetworkSiteHooks))?;
    registry.register(
        "NetworkDevice",
        Arc::new(NetworkDeviceHooks::new(Arc::clone(&plans))),
    )?;
    registry.register_additional("Monitor", Arc::new(MonitorSiteHooks))?;
    registry.register(
        "NetworkAlertPolicy",
        Arc::new(NetworkAlertPolicyHooks::new(plans)),
    )?;
    registry.register_additional(
        "NetworkDeviceDiscoveryScan",
        Arc::new(NetworkDiscoveryScanHooks),
    )?;
    Ok(())
}

pub(super) fn json_uuid_field(row: &PgRow, key: &str) -> Option<Uuid> {
    let val = row.get(key)?;
    val.as_str()
        .or_else(|| val.get("value").and_then(Value::as_str))
        .or_else(|| val.get("_id").and_then(Value::as_str))
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

/// `ModelHooks` for `"NetworkDevice"` enforcing MAC normalization, site default probe
/// inheritance, OID/table limits, monitor-backed rules, immediate poll reschedule,
/// alert policy sync, and policy monitor cleanup on delete (`#14429`).
#[derive(Debug, Default)]
pub struct NetworkDeviceHooks {
    pub(super) plans: Arc<MonitorPlanCheck>,
}

impl NetworkDeviceHooks {
    /// The hooks of a server whose plans `plans` checks.
    pub fn new(plans: Arc<MonitorPlanCheck>) -> Self {
        Self { plans }
    }
}

/// A device as it was before an update that its follow-ups need to compare it with.
struct DeviceBefore {
    id: Uuid,
    project_id: Uuid,
    site_id: Option<Uuid>,
    is_monitor_backed: bool,
    /// Whether the write changes what the site rules look at, and says nothing of its site.
    reapplies_site_rules: bool,
    has_new_address: bool,
}

struct NetworkDeviceUpdateCarry {
    devices: Vec<DeviceBefore>,
}

/// Whether the `monitoringMethod` that `row` holds, or writes, is a monitor's.
fn has_monitor_method(row: &PgRow) -> bool {
    is_monitor_backed(row.get("monitoringMethod").and_then(Value::as_str))
}

/// Whether an update writes one of `columns`.
pub(super) fn writes(update_by: &UpdateBy, columns: &[&str]) -> bool {
    columns
        .iter()
        .any(|column| update_by.data.contains_key(*column))
}

/// Has the devices of an update polled as soon as it is saved.
fn poll_now(update_by: &mut UpdateBy) {
    let now = json!(Utc::now().to_rfc3339());
    update_by
        .server_set_columns
        .insert("nextPollAt".to_string(), now);
}

/// What a device's site is rolled up from besides the status of the device, so that no change of
/// status tells of a write of it (`ROLLUP_INPUT_KEYS`). Its monitor is one: at the same site, it
/// is counted while it is not the device's.
const ROLLUP_INPUT_COLUMNS: [&str; 3] = ["isArchived", "monitorId", "monitoringMethod"];

/// Whether a probe polls a device at all, once that is not for a monitor to say.
const IS_POLLED_COLUMNS: [&str; 2] = ["isPollingEnabled", "probeId"];

/// Written when the polling of a device is turned on: how long no poll of it came is counted from
/// then, not from the last one before it was turned off, and a poll received while it was off is
/// not taken in any more. A device whose polling was on already keeps what it has.
const POLLS_COUNT_FROM_NOW_SQL: &str =
    r#"CASE WHEN "isPollingEnabled" THEN "lastPollReceivedAt" ELSE now() END"#;

/// The columns that say how a probe polls a device: one that changes is tried at once.
const POLL_CONFIG_COLUMNS: [&str; 20] = [
    "hostname",
    "probeId",
    "snmpVersion",
    "snmpCommunityString",
    "snmpPort",
    "snmpV3SecurityLevel",
    "snmpV3Username",
    "snmpV3AuthProtocol",
    "snmpV3AuthKey",
    "snmpV3PrivProtocol",
    "snmpV3PrivKey",
    "snmpV3ContextName",
    "snmpCredentialProfileId",
    "snmpOids",
    "snmpTables",
    "oidTemplateId",
    "walkInterfaces",
    "collectEndpoints",
    "isPollingEnabled",
    "pollingIntervalInMinutes",
];

/// What turning on the polling of a device that takes its status from a monitor is told.
const MONITOR_BACKED_IS_NOT_POLLED_MESSAGE: &str = "This device is monitor-backed, so there is nothing to poll: the status of its bound monitor is its status. Switch its monitoring method to Probe first.";

/// Maximum allowed polling interval for a network device (1 year = 525,600 minutes) so stale-poll
/// cutoff arithmetic cannot underflow PostgreSQL's timestamp range.
const MAX_POLLING_INTERVAL_IN_MINUTES: i32 = 525_600;

/// What a save is refused with that has a device polled at no interval.
const POLLING_INTERVAL_ERROR: &str = "Polling Interval must be at least 1 minute.";

/// What a save is refused with when a polling interval exceeds [`MAX_POLLING_INTERVAL_IN_MINUTES`].
const POLLING_INTERVAL_MAX_ERROR: &str = "Polling Interval must be at most 525600 minutes.";

/// Whether `minutes`, a device's polling interval, is none that it could be polled at. Without one
/// it is polled every five minutes.
fn is_no_interval(minutes: Option<&Value>) -> bool {
    number(minutes).is_some_and(|minutes| minutes < 1.0)
}

/// Whether `minutes` exceeds [`MAX_POLLING_INTERVAL_IN_MINUTES`].
fn is_interval_too_large(minutes: Option<&Value>) -> bool {
    number(minutes).is_some_and(|minutes| minutes > f64::from(MAX_POLLING_INTERVAL_IN_MINUTES))
}

/// What the probe found last says nothing of a device that its monitor speaks for from now on
/// (`pollResidueReset`).
const FORGET_POLLS_SQL: &str = r#"
    UPDATE "NetworkDevice"
    SET "lastSeenAt" = NULL, "lastPolledAt" = NULL, "isReachable" = NULL,
        "isSnmpReachable" = NULL, "lastSnmpSeenAt" = NULL,
        "interfacesTotal" = NULL, "interfacesUp" = NULL, "interfacesDown" = NULL,
        "updatedAt" = now(), "version" = "version" + 1
    WHERE "_id" = ANY($1)"#;

/// What its monitor said says nothing of a device that its probe polls from now on: it is
/// Pending until its first poll, which is due at once, and its polls are missed from now on only.
const FORGET_MONITOR_SQL: &str = r#"
    UPDATE "NetworkDevice"
    SET "currentMonitorStatusId" = NULL, "isReachable" = NULL,
        "isSnmpReachable" = NULL, "lastSnmpSeenAt" = NULL,
        "isPollingEnabled" = $2, "nextPollAt" = now(), "lastPollReceivedAt" = now(),
        "updatedAt" = now(), "version" = "version" + 1
    WHERE "_id" = ANY($1)"#;

/// Has those of `devices` that nobody polls any more forget what their last poll found. Never
/// fails: the devices are saved, and the sweep of the sites' rollups does it again.
async fn forget_last_polls(pool: &PgPool, devices: &[Uuid]) {
    if let Err(err) = forget_polls_nobody_renews(pool, Some(devices)).await {
        tracing::error!(
            "Those of the network devices {devices:?} that nobody polls still show what their last polls found: {err}"
        );
    }
}

/// Has those of `devices` that take their status from a monitor show what that monitor has now.
/// Never fails: the devices are saved.
async fn take_status_of_monitors(pool: &PgPool, devices: &[Uuid]) {
    let of_devices = MonitorBacked::Devices(devices);
    if let Err(err) = restamp_monitor_backed_devices(pool, of_devices).await {
        tracing::error!(
            "Network devices {devices:?} did not take the status of their monitors: {err}"
        );
    }
}

/// Has the devices that a write of their method or their monitor reached start over: one that
/// moved between its probe and a monitor forgets what the other said of it, and one that takes
/// its status from a monitor has that monitor's now. Never fails: the devices are saved.
async fn follow_method(pool: &PgPool, data: &PgRow, before: &[DeviceBefore], updated: &[Uuid]) {
    if data.contains_key("monitoringMethod") {
        let is_to_monitor = has_monitor_method(data);
        let moved: Vec<Uuid> = before
            .iter()
            .filter(|device| device.is_monitor_backed != is_to_monitor)
            .map(|device| device.id)
            .collect();
        if !moved.is_empty() {
            let forgotten = if is_to_monitor {
                sqlx::query(FORGET_POLLS_SQL).bind(&moved)
            } else {
                let is_polled = data.get("isPollingEnabled") != Some(&Value::Bool(false));
                sqlx::query(FORGET_MONITOR_SQL).bind(&moved).bind(is_polled)
            };
            if let Err(err) = forgotten.execute(pool).await {
                tracing::error!(
                    "Network devices {moved:?} still show what was found before their monitoring method changed: {err}"
                );
            }
        }
    }
    take_status_of_monitors(pool, updated).await;
}

/// The sites, each with its project, that an update of these devices has rolled up again: those
/// that a device left and joined, and those of the devices whose rollup inputs it wrote. The
/// settings page sends the method on every save, so a method alone counts for the devices it
/// moved between their probe and a monitor only (`devicesWithRollupInputsWritten`).
fn sites_to_roll_up(update_by: &UpdateBy, before: &[DeviceBefore]) -> Vec<(Uuid, Option<Uuid>)> {
    if writes(update_by, &["siteId"]) {
        let joined = json_uuid_field(&update_by.data, "siteId");
        return before
            .iter()
            .flat_map(|device| [device.site_id, joined].map(|site| (device.project_id, site)))
            .collect();
    }
    let reaches_all = writes(update_by, &["isArchived", "monitorId"]);
    let writes_method = writes(update_by, &["monitoringMethod"]);
    let is_to_monitor = has_monitor_method(&update_by.data);
    before
        .iter()
        .filter(|device| {
            reaches_all || (writes_method && is_to_monitor != device.is_monitor_backed)
        })
        .map(|device| (device.project_id, device.site_id))
        .collect()
}

/// What alert policies cover a device by (`isAlertPolicyRelevantWrite`).
const ALERT_POLICY_COLUMNS: [&str; 6] = [
    "siteId",
    "networkDeviceRoleId",
    "labels",
    "isArchived",
    "monitoringMethod",
    "probeId",
];

/// The devices one write reconciles with the policies at once; more are left to the sweep
/// (`MAX_INLINE_RECONCILE_DEVICES`).
pub(super) const MAX_INLINE_RECONCILE_DEVICES: usize = 5;

/// What the site assignment rules look at of a device (`SITE_RULE_IDENTITY_COLUMNS`).
pub(super) const SITE_RULE_COLUMNS: [&str; 4] = ["hostname", "name", "sysName", "dnsName"];

/// Puts the device where the site rules put it. A failure is logged: the device is written.
pub(super) async fn assign_site_by_rules(service: &PgService, pool: &PgPool, device_id: Uuid) {
    if let Err(err) = assign_site(service, pool, device_id).await {
        tracing::error!("The site rules could not be applied to network device {device_id}: {err}");
    }
}

/// Everything that discovery read of a device was read at its address: another address is
/// another machine. The next scan, poll and walk of a router read it again.
const FORGET_DETAILS_SQL: &str =
    r#"UPDATE "NetworkDevice" SET "discoveredDetails" = NULL WHERE "_id" = ANY($1)"#;

/// Names a device that is added without a name after its hostname, and takes the spaces from
/// around a name that is given (`fillDeviceNameOnCreate`). With neither, it is left to the check
/// of the required fields to say which one is missing.
pub(super) fn settle_name(data: &mut PgRow) {
    let text = |column: &str| match data.get(column) {
        None | Some(Value::Null) => Some(String::new()),
        Some(Value::String(text)) => Some(text.trim().to_string()),
        Some(Value::Number(number)) => Some(number.to_string()),
        // No text: that is refused further on.
        Some(_) => None,
    };
    let Some(mut name) = text("name") else {
        return;
    };
    if name.is_empty() {
        name = text("hostname").unwrap_or_default();
    }
    if !name.is_empty() {
        data.insert("name".to_string(), json!(name));
    }
}

/// What a create says of the name discovery or a rule gave the device
/// (`recordDiscoveredNameOnCreate`): a rule's name is kept as one only while it is the
/// device's, and the discovered name is the device's unless a rule named it.
pub(super) fn record_discovered_name(data: &mut PgRow) -> Result<(), DbError> {
    let text = |data: &PgRow, column: &str| {
        data.get(column)
            .and_then(Value::as_str)
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
    };
    let source = match data.get("discoveredNameSource") {
        None | Some(Value::Null) => None,
        Some(_) => match text(data, "discoveredNameSource") {
            None => None,
            Some(source) => Some(DeviceNameSource::read(Some(&source)).ok_or_else(|| {
                DbError::BadData(
                    "Discovered Name Source must be one of: system-name, netbios-name, dns-name, address."
                        .to_string(),
                )
            })?),
        },
    };
    let name = text(data, "name");
    let is_named_by_rule = name.is_some() && text(data, "ruleAssignedName") == name;
    let discovered_name = if is_named_by_rule {
        text(data, "discoveredName")
    } else {
        name
    };
    if !is_named_by_rule {
        data.remove("ruleAssignedName");
    }
    match (source, discovered_name) {
        (Some(source), Some(discovered_name)) => {
            data.insert("discoveredNameSource".to_string(), json!(source.as_str()));
            data.insert("discoveredName".to_string(), json!(discovered_name));
        }
        _ => {
            data.remove("discoveredNameSource");
            data.remove("discoveredName");
        }
    }
    Ok(())
}

/// The most addresses a device has besides the one it is polled at
/// (`NetworkDeviceOtherAddressesUtil`).
const MAX_OTHER_ADDRESSES: usize = 10;

/// Puts the addresses a write gives a device into the form its traps, logs and flows are
/// matched by, and refuses what no datagram comes from.
pub(super) fn settle_addresses(data: &mut PgRow) -> Result<(), DbError> {
    let bad = |refusal: &str| Err(DbError::BadData(refusal.to_string()));
    let settled = match data.get("macAddress") {
        None | Some(Value::Null) => None,
        Some(Value::String(mac)) if mac.trim().is_empty() => Some(Value::Null),
        Some(Value::String(mac)) => match normalize_mac(mac) {
            Some(mac) => Some(json!(mac)),
            None => return bad("MAC Address must be six pairs of hex digits, for example aa:bb:cc:dd:ee:ff. Dashes, dots and bare hex are accepted too."),
        },
        Some(_) => return bad("MAC Address must be text."),
    };
    if let Some(mac) = settled {
        data.insert("macAddress".to_string(), mac);
    }

    let others = match data.get("otherAddresses") {
        None | Some(Value::Null) => return Ok(()),
        Some(Value::String(others)) => others,
        Some(_) => return bad("Other Addresses must be text."),
    };
    let mut addresses: Vec<String> = Vec::new();
    let mut others_are_not: Vec<&str> = Vec::new();
    let typed = others.split(|c: char| matches!(c, ',' | ';') || c.is_whitespace());
    for typed in typed.filter(|typed| !typed.is_empty()) {
        match typed.parse::<IpAddr>() {
            Ok(address) => addresses.push(address.to_canonical().to_string()),
            Err(_) => others_are_not.push(typed),
        }
    }
    if !others_are_not.is_empty() {
        return bad(&format!(
            "Other Addresses takes IP addresses only, separated by commas. Not an IP address: {}.",
            others_are_not.join(", ")
        ));
    }
    let mut seen = HashSet::new();
    addresses.retain(|address| seen.insert(address.clone()));
    if addresses.len() > MAX_OTHER_ADDRESSES {
        return bad(&format!(
            "Other Addresses takes up to {MAX_OTHER_ADDRESSES} addresses."
        ));
    }
    let settled = Some(addresses.join(", ")).filter(|addresses| !addresses.is_empty());
    data.insert("otherAddresses".to_string(), json!(settled));
    Ok(())
}

pub(super) struct NetworkDeviceDeleteCarry {
    pub(super) devices: Vec<(Uuid, Uuid, Option<Uuid>)>,
}

#[async_trait]
impl ModelHooks for NetworkDeviceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        settle_addresses(&mut create_by.data)?;
        read_own_tables(&mut create_by.data)?;
        read_own_oids(&mut create_by.data, &[])?;
        if is_no_interval(create_by.data.get("pollingIntervalInMinutes")) {
            return Err(DbError::BadData(POLLING_INTERVAL_ERROR.to_string()));
        }
        if is_interval_too_large(create_by.data.get("pollingIntervalInMinutes")) {
            return Err(DbError::BadData(POLLING_INTERVAL_MAX_ERROR.to_string()));
        }
        settle_name(&mut create_by.data);
        record_discovered_name(&mut create_by.data)?;
        let manufacturer = ManufacturerInputs::of_row(&create_by.data).manufacturer();
        create_by
            .data
            .insert("manufacturer".to_string(), json!(manufacturer));

        if has_monitor_method(&create_by.data) {
            create_by
                .data
                .insert("isPollingEnabled".to_string(), Value::Bool(false));
        } else if json_uuid_field(&create_by.data, "probeId").is_none() {
            let site = json_uuid_field(&create_by.data, "siteId");
            if let (Some(pool), Some(site)) = (ctx.service.primary_pool(), site) {
                if let Some(probe) = default_probe_of_site(pool, site).await? {
                    create_by.data.insert("probeId".to_string(), json!(probe));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created_row: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(created_row);
        };
        if let Some(project_id) = json_uuid_field(&created_row, "projectId") {
            // Its site first: the alert policies of the site are the device's.
            let device_id = json_uuid_field(&created_row, "_id");
            if let Some(site_id) = json_uuid_field(&created_row, "siteId") {
                request_site_rollups(pool, project_id, &[site_id]).await;
            } else if let Some(device_id) = device_id {
                assign_site_by_rules(ctx.service, pool, device_id).await;
            }
            if has_monitor_method(&on_create.create_by.data) {
                take_status_of_monitors(pool, device_id.as_slice()).await;
            }
            PolicyEngine::new(ctx.service, pool, &self.plans)
                .sync_devices(project_id, device_id.as_slice())
                .await;
        }
        Ok(created_row)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        settle_addresses(&mut update_by.data)?;
        if writes(&update_by, &["macAddress"]) && !writes(&update_by, &["isMacAddressLearned"]) {
            // A learned address is corrected by the next ARP table, a typed one is kept.
            update_by
                .server_set_columns
                .insert("isMacAddressLearned".to_string(), Value::Bool(false));
        }
        read_own_tables(&mut update_by.data)?;
        if is_interval_too_large(update_by.data.get("pollingIntervalInMinutes")) {
            return Err(DbError::BadData(POLLING_INTERVAL_MAX_ERROR.to_string()));
        }

        let becomes_monitor_backed = has_monitor_method(&update_by.data);
        let becomes_polled = !becomes_monitor_backed && writes(&update_by, &["monitoringMethod"]);
        let turns_polling_on = !becomes_monitor_backed
            && update_by.data.get("isPollingEnabled") == Some(&Value::Bool(true));
        if becomes_monitor_backed {
            // Nobody polls it any more, whatever else the write says.
            update_by
                .server_set_columns
                .insert("isPollingEnabled".to_string(), Value::Bool(false));
        }
        if writes(&update_by, &POLL_CONFIG_COLUMNS) {
            poll_now(&mut update_by);
        }
        if turns_polling_on {
            update_by.row_write_sql.insert(
                "lastPollReceivedAt".to_string(),
                POLLS_COUNT_FROM_NOW_SQL.to_string(),
            );
        }

        let moves = writes(&update_by, &["siteId"]);
        let links = json_uuid_field(&update_by.data, "oidTemplateId").is_some();
        let sends_no_interval = is_no_interval(update_by.data.get("pollingIntervalInMinutes"));
        let is_compared = moves
            || turns_polling_on
            || links
            || sends_no_interval
            || writes(&update_by, &["snmpOids"])
            || writes(&update_by, &SITE_RULE_COLUMNS)
            || writes(&update_by, &ALERT_POLICY_COLUMNS)
            || writes(&update_by, &ROLLUP_INPUT_COLUMNS);
        if !is_compared {
            return Ok(OnUpdate::new(update_by));
        }
        let columns = [
            "_id",
            "projectId",
            "siteId",
            "monitoringMethod",
            "probeId",
            "oidTemplateId",
            "pollingIntervalInMinutes",
        ];
        let select = columns
            .iter()
            .chain(&SITE_RULE_COLUMNS)
            .chain(links.then_some(&"snmpOids"))
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        read_own_oids(&mut update_by.data, &rows)?;
        // A device that was saved with none goes on, and the rest of it can be changed.
        let has_an_interval = |row: &PgRow| !is_no_interval(row.get("pollingIntervalInMinutes"));
        if sends_no_interval && rows.iter().any(has_an_interval) {
            return Err(DbError::BadData(POLLING_INTERVAL_ERROR.to_string()));
        }
        let identity = |value: Option<&Value>| {
            let text = value.and_then(Value::as_str).unwrap_or_default();
            text.trim().to_lowercase()
        };
        let devices: Vec<DeviceBefore> = rows
            .iter()
            .filter_map(|row| {
                let site_id = json_uuid_field(row, "siteId");
                let is_named_anew = |column: &&str| {
                    update_by.data.get(*column).is_some_and(|written| {
                        site_id.is_none() || identity(Some(written)) != identity(row.get(*column))
                    })
                };
                let address = update_by.data.get("hostname");
                Some(DeviceBefore {
                    id: json_uuid_field(row, "_id")?,
                    project_id: json_uuid_field(row, "projectId")?,
                    site_id,
                    is_monitor_backed: has_monitor_method(row),
                    reapplies_site_rules: !moves && SITE_RULE_COLUMNS.iter().any(is_named_anew),
                    has_new_address: address.is_some()
                        && identity(address) != identity(row.get("hostname")),
                })
            })
            .collect();
        if turns_polling_on
            && !becomes_polled
            && devices.iter().any(|device| device.is_monitor_backed)
        {
            return Err(DbError::BadData(
                MONITOR_BACKED_IS_NOT_POLLED_MESSAGE.to_string(),
            ));
        }
        // Devices that come to a site without a probe take the site's, as new ones do. A write
        // gives all its devices the same, so it gives none when one of them has a probe or a
        // monitor of its own.
        let joined = json_uuid_field(&update_by.data, "siteId")
            .filter(|_| !rows.is_empty() && !writes(&update_by, &["probeId"]));
        let is_to_be_polled = |row: &PgRow| {
            let has_monitor = !becomes_polled && has_monitor_method(row);
            !becomes_monitor_backed && !has_monitor && json_uuid_field(row, "probeId").is_none()
        };
        if let (Some(site), Some(pool)) = (joined, ctx.service.primary_pool()) {
            if rows.iter().all(is_to_be_polled) {
                if let Some(probe) = default_probe_of_site(pool, site).await? {
                    update_by.data.insert("probeId".to_string(), json!(probe));
                    poll_now(&mut update_by);
                }
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(NetworkDeviceUpdateCarry { devices }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        if updated_ids.is_empty() {
            return Ok(());
        }
        let carry = on_update.carry_forward.take::<NetworkDeviceUpdateCarry>();
        let mut before = carry.map(|carry| carry.devices).unwrap_or_default();
        let updated: HashSet<&Uuid> = updated_ids.iter().collect();
        before.retain(|device| updated.contains(&device.id));
        let update_by = &on_update.update_by;

        // Its status before its site, which is rolled up from it.
        if writes(update_by, &["monitoringMethod", "monitorId"]) {
            follow_method(pool, &update_by.data, &before, updated_ids).await;
        }
        if writes(update_by, &IS_POLLED_COLUMNS) {
            forget_last_polls(pool, updated_ids).await;
        }
        let sites = sites_to_roll_up(update_by, &before);
        roll_up_sites(pool, sites).await;
        for device in before.iter().filter(|device| device.reapplies_site_rules) {
            assign_site_by_rules(ctx.service, pool, device.id).await;
        }
        let moved: Vec<Uuid> = before
            .iter()
            .filter(|device| device.has_new_address)
            .map(|device| device.id)
            .collect();
        if !moved.is_empty() {
            let forget = sqlx::query(FORGET_DETAILS_SQL).bind(&moved);
            if let Err(err) = forget.execute(pool).await {
                tracing::error!("What discovery read of network devices at the addresses they had before could not be cleared: {err}");
            }
        }
        if !moved.is_empty() || writes(update_by, &MANUFACTURER_INPUTS) {
            if let Err(err) = refresh_manufacturer(pool, updated_ids).await {
                tracing::error!(
                    "The updated network devices' makers were not worked out again: {err}"
                );
            }
        }
        if writes(update_by, &ALERT_POLICY_COLUMNS)
            && updated_ids.len() <= MAX_INLINE_RECONCILE_DEVICES
        {
            let mut devices_of: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
            for device in &before {
                devices_of
                    .entry(device.project_id)
                    .or_default()
                    .push(device.id);
            }
            let engine = PolicyEngine::new(ctx.service, pool, &self.plans);
            for (project_id, devices) in devices_of {
                engine.sync_devices(project_id, &devices).await;
            }
        }
        Ok(())
    }

    /// The monitors made for a device go before it does: the database keeps a device while one is
    /// there ([`delete_monitors_made_for_devices`]).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        for col in ["_id", "projectId", "siteId"] {
            select.insert(col.to_string(), Value::Bool(true));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let devices: Vec<(Uuid, Uuid, Option<Uuid>)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    json_uuid_field(r, "_id")?,
                    json_uuid_field(r, "projectId")?,
                    json_uuid_field(r, "siteId"),
                ))
            })
            .collect();
        if let Some(pool) = ctx.service.primary_pool() {
            let mut device_ids: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
            for (device_id, project_id, _) in &devices {
                device_ids.entry(*project_id).or_default().push(*device_id);
            }
            let policies = PolicyEngine::new(ctx.service, pool, &self.plans);
            delete_monitors_made_for_devices(
                (ctx.service, pool),
                &policies,
                &delete_by.props,
                &device_ids,
            )
            .await?;
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(NetworkDeviceDeleteCarry { devices }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_delete.carry_forward.take::<NetworkDeviceDeleteCarry>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        for (_, project_id, site_id) in carry.devices {
            if let Some(sid) = site_id {
                request_network_site_rollup(pool, project_id, sid).await;
            }
        }
        Ok(())
    }
}

/// A write that points policies at a template.
struct PointedAtTemplate {
    /// Those of the policies that named another template before.
    of_other_template: Vec<Uuid>,
}

/// `ModelHooks` for `"NetworkAlertPolicy"` keeping policy-owned monitors and
/// `coveredDeviceCount` continuously synchronized (`#14429`). A save does not wait for the
/// monitors: a job makes, changes and deletes them ([`queue_policy_sync`]).
#[derive(Debug, Default)]
pub struct NetworkAlertPolicyHooks {
    pub(super) plans: Arc<MonitorPlanCheck>,
}

impl NetworkAlertPolicyHooks {
    /// The hooks of a server whose plans `plans` checks.
    pub fn new(plans: Arc<MonitorPlanCheck>) -> Self {
        Self { plans }
    }
}

#[async_trait]
impl ModelHooks for NetworkAlertPolicyHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_create(ctx, &mut create_by).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created_row: PgRow,
    ) -> Result<PgRow, DbError> {
        let policy_id = json_uuid_field(&created_row, "_id");
        if let (Some(pool), Some(policy_id)) = (ctx.service.primary_pool(), policy_id) {
            queue_policy_sync(pool, policy_id, true).await;
        }
        Ok(created_row)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_update(ctx, &mut update_by).await?;
        let Some(template) = json_uuid_field(&update_by.data, "monitorTemplateId") else {
            return Ok(OnUpdate::new(update_by));
        };
        let select = Map::from_iter(
            ["_id", "monitorTemplateId"].map(|column| (column.to_string(), Value::Bool(true))),
        );
        let policies = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let of_other_template = policies
            .iter()
            .filter(|policy| json_uuid_field(policy, "monitorTemplateId") != Some(template))
            .filter_map(|policy| json_uuid_field(policy, "_id"))
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(PointedAtTemplate { of_other_template }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let engine = PolicyEngine::new(ctx.service, pool, &self.plans);
        let pointed = on_update.carry_forward.take::<PointedAtTemplate>();
        let saved_by = on_update.update_by.props.user_id.as_deref();
        let saved_by = saved_by.and_then(|id| Uuid::parse_str(id.trim()).ok());
        for &pid in updated_ids {
            // Also when it names the same template again: that goes on with a move that a person
            // stopped, or that failed. The devices keep their monitors meanwhile.
            if pointed.is_some() {
                if let Err(err) = engine.start_move_to_template(pid, saved_by).await {
                    tracing::error!(
                        policy_id = %pid,
                        error = %err,
                        "a network alert policy's monitors do not move to its template"
                    );
                }
            }
            let is_on_new_template = pointed
                .as_ref()
                .is_some_and(|pointed| pointed.of_other_template.contains(&pid));
            queue_policy_sync(pool, pid, is_on_new_template).await;
        }
        Ok(())
    }

    /// The policy's monitors go before the policy does (`NetworkAlertPolicyService.onBeforeDelete`):
    /// those of the policies this delete removes and no others, since the delete is held to the
    /// policies its caller may delete. A monitor that cannot be deleted keeps its policy too.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let policies = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnDelete::new(delete_by));
        };
        let engine = PolicyEngine::new(ctx.service, pool, &self.plans);
        for policy in &policies {
            let (Some(policy_id), Some(project_id)) = (
                json_uuid_field(policy, "_id"),
                json_uuid_field(policy, "projectId"),
            ) else {
                continue;
            };
            let deleted = engine
                .delete_monitors_of_policy(project_id, policy_id)
                .await?;
            if deleted > 0 {
                tracing::debug!(
                    "NetworkAlertPolicy {policy_id} deleted; removed {deleted} monitor(s) it owned."
                );
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}
