use super::alert_policy_checks::{check_create, check_update};
use super::deleted_devices::delete_monitors_made_for_devices;
use super::*;
use std::collections::BTreeMap;

// ============================================================================
// #14429 — ModelHooks for NetworkSite, NetworkDevice, NetworkAlertPolicy, Scan
// ============================================================================

/// Registers all Wave 4 `#14429` network lifecycle `ModelHooks`:
/// - `NetworkSiteHooks` (materializedPath, depth, cycle/self-parent/cross-project/type validation, subtree move)
/// - `NetworkDeviceHooks` (MAC normalization, site default probe, OID limits, monitor-backed guard, policy sync/cleanup)
/// - `NetworkAlertPolicyHooks` (template, scope and caller checks, reconcile on create/update/pause, cleanup on delete)
/// - `NetworkDiscoveryScanHooks` (reset `status = 'Pending'` on target change).
///
/// Wire into `ou-domain-core/src/hooks.rs::register_model_hooks_with_billing`:
/// `crate::network_parity::register_network_hooks(registry)?;`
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
    registry.register(
        "NetworkAlertPolicy",
        Arc::new(NetworkAlertPolicyHooks::new(plans)),
    )?;
    registry.register_additional(
        "NetworkDeviceDiscoveryScan",
        Arc::new(NetworkDiscoveryScanHooks::default()),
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

pub(super) fn query_single_uuid(query: &Map<String, Value>) -> Option<Uuid> {
    let val = query.get("_id").or_else(|| query.get("id"))?;
    val.as_str()
        .or_else(|| val.get("value").and_then(Value::as_str))
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

/// `ModelHooks` for `"NetworkSite"` enforcing hierarchy invariants (`#14429`).
#[derive(Debug, Default)]
pub struct NetworkSiteHooks;

pub(super) struct NetworkSiteMoveCarry {
    pub(super) site_id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) old_path: Option<String>,
    pub(super) new_path: String,
    pub(super) depth_delta: i32,
    pub(super) old_parent_id: Option<Uuid>,
    pub(super) new_parent_id: Option<Uuid>,
}

#[async_trait]
impl ModelHooks for NetworkSiteHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let site_id = json_uuid_field(&create_by.data, "_id").unwrap_or_else(Uuid::new_v4);
        create_by
            .data
            .insert("_id".to_string(), json!(site_id.to_string()));
        let project_id = json_uuid_field(&create_by.data, "projectId");
        let parent_id = json_uuid_field(&create_by.data, "parentSiteId");
        let site_type_id = json_uuid_field(&create_by.data, "networkSiteTypeId");

        if let Some(pid) = parent_id {
            if pid == site_id {
                return Err(DbError::BadData(
                    "A site cannot be its own parent.".to_string(),
                ));
            }
            if let Some(pool) = ctx.service.primary_pool() {
                let parent_row = sqlx::query(
                    r#"SELECT "projectId", "materializedPath", "depth", "networkSiteTypeId"
                       FROM "NetworkSite"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;

                let Some(pr) = parent_row else {
                    return Err(DbError::BadData(
                        "Parent site was not found in this project.".to_string(),
                    ));
                };
                let parent_project: Uuid = pr
                    .try_get("projectId")
                    .map_err(|e| DbError::Database(e.to_string()))?;
                if project_id.is_some_and(|p| p != parent_project) {
                    return Err(DbError::BadData(
                        "Parent site must belong to the same project.".to_string(),
                    ));
                }
                let parent_depth: i32 = pr
                    .try_get::<Option<i32>, _>("depth")
                    .ok()
                    .flatten()
                    .unwrap_or(0);
                let new_depth = parent_depth + 1;
                if new_depth > MAX_NETWORK_SITE_DEPTH {
                    return Err(DbError::BadData(format!(
                        "Site hierarchy cannot exceed depth {MAX_NETWORK_SITE_DEPTH}."
                    )));
                }
                let parent_type: Option<Uuid> = pr.try_get("networkSiteTypeId").ok().flatten();
                validate_site_type_pairing(
                    pool,
                    project_id.unwrap_or(parent_project),
                    site_type_id,
                    parent_type,
                )
                .await?;
                let parent_mp: Option<String> = pr.try_get("materializedPath").ok().flatten();
                let parent_mp_effective =
                    parent_mp.unwrap_or_else(|| format_site_materialized_path(None, pid));
                let mp = format_site_materialized_path(Some(&parent_mp_effective), site_id);
                create_by
                    .data
                    .insert("materializedPath".to_string(), json!(mp));
                create_by.data.insert("depth".to_string(), json!(new_depth));
            }
        } else {
            let mp = format_site_materialized_path(None, site_id);
            create_by
                .data
                .insert("materializedPath".to_string(), json!(mp));
            create_by.data.insert("depth".to_string(), json!(0));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_parent = update_by.data.contains_key("parentSiteId");
        let touches_type = update_by.data.contains_key("networkSiteTypeId");
        if !touches_parent && !touches_type {
            return Ok(OnUpdate::new(update_by));
        }
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(OnUpdate::new(update_by));
        };
        let Some(site_id) = query_single_uuid(&update_by.query) else {
            return Ok(OnUpdate::new(update_by));
        };
        let cur_row = sqlx::query(
            r#"SELECT "projectId", "parentSiteId", "materializedPath", "depth", "networkSiteTypeId"
               FROM "NetworkSite"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(site_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let Some(cur) = cur_row else {
            return Ok(OnUpdate::new(update_by));
        };

        let project_id: Uuid = cur
            .try_get("projectId")
            .map_err(|e| DbError::Database(e.to_string()))?;
        let old_parent_id: Option<Uuid> = cur.try_get("parentSiteId").ok().flatten();
        let old_path: Option<String> = cur.try_get("materializedPath").ok().flatten();
        let old_depth: i32 = cur
            .try_get::<Option<i32>, _>("depth")
            .ok()
            .flatten()
            .unwrap_or(0);
        let old_type_id: Option<Uuid> = cur.try_get("networkSiteTypeId").ok().flatten();

        let new_parent_id = if touches_parent {
            json_uuid_field(&update_by.data, "parentSiteId")
        } else {
            old_parent_id
        };
        let new_type_id = if touches_type {
            json_uuid_field(&update_by.data, "networkSiteTypeId")
        } else {
            old_type_id
        };

        let (new_path, new_depth, parent_type_id) = if let Some(pid) = new_parent_id {
            if pid == site_id {
                return Err(DbError::BadData(
                    "A site cannot be its own parent.".to_string(),
                ));
            }
            let parent_row = sqlx::query(
                r#"SELECT "projectId", "materializedPath", "depth", "networkSiteTypeId"
                   FROM "NetworkSite"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;

            let Some(pr) = parent_row else {
                return Err(DbError::BadData(
                    "Parent site was not found in this project.".to_string(),
                ));
            };
            let parent_project: Uuid = pr
                .try_get("projectId")
                .map_err(|e| DbError::Database(e.to_string()))?;
            if parent_project != project_id {
                return Err(DbError::BadData(
                    "Parent site must belong to the same project.".to_string(),
                ));
            }
            let parent_mp: Option<String> = pr.try_get("materializedPath").ok().flatten();
            let self_segment = format!("/{}/", site_id.to_string().to_ascii_lowercase());
            if parent_mp
                .as_deref()
                .is_some_and(|mp| mp.to_ascii_lowercase().contains(&self_segment))
                || is_site_descendant_via_parent_walk(pool, pid, site_id).await
            {
                return Err(DbError::BadData(
                    "Moving a site under one of its own descendants would create a cycle."
                        .to_string(),
                ));
            }
            let parent_depth: i32 = pr
                .try_get::<Option<i32>, _>("depth")
                .ok()
                .flatten()
                .unwrap_or(0);
            let nd = parent_depth + 1;
            if nd > MAX_NETWORK_SITE_DEPTH {
                return Err(DbError::BadData(format!(
                    "Site hierarchy cannot exceed depth {MAX_NETWORK_SITE_DEPTH}."
                )));
            }
            let parent_mp_effective =
                parent_mp.unwrap_or_else(|| format_site_materialized_path(None, pid));
            let np = format_site_materialized_path(Some(&parent_mp_effective), site_id);
            let pt: Option<Uuid> = pr.try_get("networkSiteTypeId").ok().flatten();
            (np, nd, pt)
        } else {
            (format_site_materialized_path(None, site_id), 0, None)
        };

        validate_site_type_pairing(pool, project_id, new_type_id, parent_type_id).await?;

        update_by
            .server_set_columns
            .insert("materializedPath".to_string(), json!(new_path.clone()));
        update_by
            .server_set_columns
            .insert("depth".to_string(), json!(new_depth));

        let carry = NetworkSiteMoveCarry {
            site_id,
            project_id,
            old_path,
            new_path,
            depth_delta: new_depth - old_depth,
            old_parent_id,
            new_parent_id,
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<NetworkSiteMoveCarry>() else {
            return Ok(());
        };
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };

        if let Some(old_prefix) = carry.old_path.as_deref().filter(|p| *p != carry.new_path) {
            let like_pat = format!("{old_prefix}%");
            let _ = sqlx::query(
                r#"UPDATE "NetworkSite"
                   SET "materializedPath" = $3 || substring("materializedPath" FROM length($2) + 1),
                       "depth" = COALESCE("depth", 0) + $4,
                       "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND "_id" <> $5
                     AND "materializedPath" LIKE $6
                     AND "deletedAt" IS NULL"#,
            )
            .bind(carry.project_id)
            .bind(old_prefix)
            .bind(&carry.new_path)
            .bind(carry.depth_delta)
            .bind(carry.site_id)
            .bind(&like_pat)
            .execute(pool)
            .await;
        }

        if let Some(old_p) = carry.old_parent_id {
            request_network_site_rollup(pool, carry.project_id, old_p).await;
        }
        if let Some(new_p) = carry.new_parent_id {
            request_network_site_rollup(pool, carry.project_id, new_p).await;
        }
        Ok(())
    }
}

pub(super) async fn is_site_descendant_via_parent_walk(
    pool: &PgPool,
    candidate: Uuid,
    ancestor: Uuid,
) -> bool {
    let mut cur = Some(candidate);
    for _ in 0..=(MAX_NETWORK_SITE_DEPTH + 4) {
        let Some(id) = cur else {
            return false;
        };
        if id == ancestor {
            return true;
        }
        cur = sqlx::query_scalar::<_, Option<Uuid>>(
            r#"SELECT "parentSiteId" FROM "NetworkSite" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .flatten();
    }
    false
}

pub(super) async fn validate_site_type_pairing(
    pool: &PgPool,
    project_id: Uuid,
    child_type_id: Option<Uuid>,
    parent_type_id: Option<Uuid>,
) -> Result<(), DbError> {
    let Some(ctid) = child_type_id else {
        return Ok(());
    };
    let required_parent_type: Option<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "parentNetworkSiteTypeId"
           FROM "NetworkSiteType"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(ctid)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(req_parent_opt) = required_parent_type else {
        return Err(DbError::BadData(
            "Selected site type does not belong to this project.".to_string(),
        ));
    };
    if let Some(req_parent) = req_parent_opt {
        if parent_type_id != Some(req_parent) {
            return Err(DbError::BadData(
                "This site type requires a parent site of its configured parent site type."
                    .to_string(),
            ));
        }
    }
    Ok(())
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
}

struct NetworkDeviceUpdateCarry {
    devices: Vec<DeviceBefore>,
}

/// Whether the `monitoringMethod` that `row` holds, or writes, is a monitor's.
fn has_monitor_method(row: &PgRow) -> bool {
    is_monitor_backed(row.get("monitoringMethod").and_then(Value::as_str))
}

/// Whether an update writes one of `columns`, a list that it adds to or takes from included.
fn writes(update_by: &UpdateBy, columns: &[&str]) -> bool {
    let lists = update_by.list_changes.as_ref();
    columns.iter().any(|column| {
        update_by.data.contains_key(*column)
            || lists.is_some_and(|lists| lists.contains_key(*column))
    })
}

/// What a device's site is rolled up from besides the status of the device, so that no change of
/// status tells of a write of it (`ROLLUP_INPUT_KEYS`).
const ROLLUP_INPUT_COLUMNS: [&str; 3] =
    ["isArchived", "monitoringMethod", "pollingIntervalInMinutes"];

/// The columns that say how a probe polls a device: one that changes is tried at once.
const POLL_CONFIG_COLUMNS: [&str; 17] = [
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
    "snmpCredentialProfileId",
    "snmpOids",
    "snmpTables",
    "oidTemplateId",
    "isPollingEnabled",
    "pollingIntervalInMinutes",
];

/// What turning on the polling of a device that takes its status from a monitor is told.
const MONITOR_BACKED_IS_NOT_POLLED_MESSAGE: &str = "This device is monitor-backed, so there is nothing to poll: the status of its bound monitor is its status. Switch its monitoring method to Probe first.";

/// What the probe found last says nothing of a device that its monitor speaks for from now on
/// (`pollResidueReset`).
const FORGET_POLLS_SQL: &str = r#"
    UPDATE "NetworkDevice"
    SET "lastSeenAt" = NULL, "lastPolledAt" = NULL, "isReachable" = NULL,
        "isSnmpReachable" = NULL, "lastSnmpSeenAt" = NULL,
        "interfacesUp" = NULL, "interfacesDown" = NULL,
        "updatedAt" = now(), "version" = "version" + 1
    WHERE "_id" = ANY($1)"#;

/// What its monitor said says nothing of a device that its probe polls from now on: it is
/// Pending until its first poll, which is due at once.
const FORGET_MONITOR_SQL: &str = r#"
    UPDATE "NetworkDevice"
    SET "currentMonitorStatusId" = NULL, "isReachable" = NULL,
        "isSnmpReachable" = NULL, "lastSnmpSeenAt" = NULL,
        "isPollingEnabled" = $2, "nextPollAt" = now(),
        "updatedAt" = now(), "version" = "version" + 1
    WHERE "_id" = ANY($1)"#;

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
    let reaches_all = writes(update_by, &["isArchived", "pollingIntervalInMinutes"]);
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
        Some(Value::String(mac)) => {
            let mac = normalize_mac_address(mac).map_err(|e| DbError::BadData(e.to_string()))?;
            Some(json!(mac))
        }
        Some(_) => return bad("MAC Address must be text."),
    };
    if let Some(mac) = settled {
        data.insert("macAddress".to_string(), mac);
        // A learned address is corrected by the next ARP table, a typed one is kept.
        let is_learned = data.entry("isMacAddressLearned");
        is_learned.or_insert(Value::Bool(false));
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
            Ok(address) => {
                let address = address.to_canonical().to_string();
                if !addresses.contains(&address) {
                    addresses.push(address);
                }
            }
            Err(_) => others_are_not.push(typed),
        }
    }
    if !others_are_not.is_empty() {
        return bad(&format!(
            "Other Addresses takes IP addresses only, separated by commas. Not an IP address: {}.",
            others_are_not.join(", ")
        ));
    }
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
        enforce_device_oid_limits(&create_by.data)?;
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
            if let (Some(pool), Some(site_id)) = (
                ctx.service.primary_pool(),
                json_uuid_field(&create_by.data, "siteId"),
            ) {
                if let Ok(Some(row)) = sqlx::query(
                    r#"SELECT "probeId", "snmpCredentialProfileId"
                       FROM "NetworkSite"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(site_id)
                .fetch_optional(pool)
                .await
                {
                    if let Ok(Some(pid)) = row.try_get::<Option<Uuid>, _>("probeId") {
                        create_by
                            .data
                            .insert("probeId".to_string(), json!(pid.to_string()));
                    }
                    if json_uuid_field(&create_by.data, "snmpCredentialProfileId").is_none() {
                        if let Ok(Some(cred_id)) =
                            row.try_get::<Option<Uuid>, _>("snmpCredentialProfileId")
                        {
                            create_by.data.insert(
                                "snmpCredentialProfileId".to_string(),
                                json!(cred_id.to_string()),
                            );
                        }
                    }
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
        enforce_device_oid_limits(&update_by.data)?;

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
            update_by
                .server_set_columns
                .insert("nextPollAt".to_string(), json!(Utc::now().to_rfc3339()));
        }

        let moves = writes(&update_by, &["siteId"]);
        let is_compared = moves
            || turns_polling_on
            || writes(&update_by, &SITE_RULE_COLUMNS)
            || writes(&update_by, &ALERT_POLICY_COLUMNS)
            || writes(&update_by, &ROLLUP_INPUT_COLUMNS);
        if !is_compared {
            return Ok(OnUpdate::new(update_by));
        }
        let select = ["_id", "projectId", "siteId", "monitoringMethod"]
            .iter()
            .chain(&SITE_RULE_COLUMNS)
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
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
                Some(DeviceBefore {
                    id: json_uuid_field(row, "_id")?,
                    project_id: json_uuid_field(row, "projectId")?,
                    site_id,
                    is_monitor_backed: has_monitor_method(row),
                    reapplies_site_rules: !moves && SITE_RULE_COLUMNS.iter().any(is_named_anew),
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
        let sites = sites_to_roll_up(update_by, &before);
        roll_up_sites(pool, sites).await;
        for device in before.iter().filter(|device| device.reapplies_site_rules) {
            assign_site_by_rules(ctx.service, pool, device.id).await;
        }
        if writes(update_by, &MANUFACTURER_INPUTS) {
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

pub(super) fn enforce_device_oid_limits(data: &PgRow) -> Result<(), DbError> {
    if let Some(oids) = data.get("snmpOids").and_then(Value::as_array) {
        if oids.len() > MAX_NETWORK_DEVICE_CUSTOM_OIDS {
            return Err(DbError::BadData(format!(
                "A network device may have at most {MAX_NETWORK_DEVICE_CUSTOM_OIDS} custom SNMP OIDs."
            )));
        }
    }
    if let Some(tables) = data.get("snmpTables").and_then(Value::as_array) {
        if tables.len() > MAX_NETWORK_DEVICE_CUSTOM_TABLES {
            return Err(DbError::BadData(format!(
                "A network device may have at most {MAX_NETWORK_DEVICE_CUSTOM_TABLES} custom SNMP tables."
            )));
        }
    }
    Ok(())
}

/// A write that points policies at a template.
struct PointedAtTemplate {
    /// Those of the policies that named another template before.
    of_other_template: Vec<Uuid>,
}

/// `ModelHooks` for `"NetworkAlertPolicy"` keeping policy-owned monitors and
/// `coveredDeviceCount` continuously synchronized (`#14429`).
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
        if let (Some(pool), Some(pid), Some(project_id)) = (
            ctx.service.primary_pool(),
            json_uuid_field(&created_row, "_id"),
            json_uuid_field(&created_row, "projectId"),
        ) {
            let mut run = PolicyRunContext::new(project_id);
            if let Err(err) = PolicyEngine::new(ctx.service, pool, &self.plans)
                .sync_policy_on_new_template(pid, &mut run)
                .await
            {
                tracing::warn!(
                    policy_id = %pid,
                    project_id = %project_id,
                    error = %err,
                    "NetworkAlertPolicyHooks: failed to sync alert policy on create"
                );
            }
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
        let mut run = PolicyRunContext::new(Uuid::nil());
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
            let synced = if is_on_new_template {
                engine.sync_policy_on_new_template(pid, &mut run).await
            } else {
                engine.sync_policy(pid, &mut run).await
            };
            if let Err(err) = synced {
                tracing::warn!(
                    policy_id = %pid,
                    error = %err,
                    "NetworkAlertPolicyHooks: failed to sync alert policy on update"
                );
            }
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
