//! A network device's on-demand diagnostics (`NetworkDeviceDiagnostic`: a ping, a traceroute,
//! an SNMP walk, OneUptime issues #3745 and #5184), as Node's `NetworkDeviceDiagnosticService`
//! fills them in and refuses what the probe could not run. The dashboard posts only a device and
//! a type: the hostname is copied from the device, so the probe is handed the address the person
//! was looking at, the probe defaults to the device's own, and a walk is refused while the
//! device has no SNMP credentials or is being walked already. The new diagnostic is Pending, and
//! its probe hears of it within seconds rather than at its next fallback poll.

use crate::cloud_shared::select_of;
use crate::probe_pending_work::{self, feature};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{
    find_table, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgRow,
};
use ou_http_kit::{classify_ip, is_forbidden_hostname, is_private_hostname, AddressTier};
use ou_model_hooks::js;
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::Arc;

/// `NetworkDeviceDiagnosticType`, as the column stores it and the probe reads it.
pub const DIAGNOSTIC_TYPES: &[&str] = &["Ping", "Traceroute", "SNMP Walk"];
/// The SNMP walk's type.
pub const SNMP_WALK: &str = "SNMP Walk";

/// `NetworkDeviceDiagnosticStatus.Pending`.
pub const PENDING: &str = "Pending";
/// `NetworkDeviceDiagnosticStatus.InProgress`.
pub const IN_PROGRESS: &str = "In Progress";

/// `SNMP_WALK_DEFAULT_ROOT_OID`: 1.3.6.1 (internet), everything an agent exposes.
pub const SNMP_WALK_DEFAULT_ROOT_OID: &str = "1.3.6.1";
/// `SNMP_WALK_MAX_OID_LENGTH`.
pub const SNMP_WALK_MAX_OID_LENGTH: usize = 1500;
/// `SNMP_WALK_RUNNING_WINDOW_IN_MINUTES`: a walk counts as running this long after it was asked.
pub const SNMP_WALK_RUNNING_WINDOW_IN_MINUTES: i64 = 3;

/// `SNMP_WALK_INVALID_ROOT_MESSAGE`.
pub const SNMP_WALK_INVALID_ROOT_MESSAGE: &str =
    "The starting OID must be a numeric OID such as 1.3.6.1.2.1.1, not a MIB name.";
/// `SNMP_WALK_INVALID_AFTER_MESSAGE`.
pub const SNMP_WALK_INVALID_AFTER_MESSAGE: &str =
    "The OID to continue after must be a numeric OID inside the subtree being walked.";
/// `SNMP_WALK_NO_CREDENTIALS_MESSAGE`.
pub const SNMP_WALK_NO_CREDENTIALS_MESSAGE: &str = "This device has no SNMP credentials to walk it with. Add a community string or an SNMPv3 user in its Settings, or give it (or its site) an SNMP credential profile.";
/// `SNMP_WALK_CREDENTIALS_UNREADABLE_MESSAGE`.
pub const SNMP_WALK_CREDENTIALS_UNREADABLE_MESSAGE: &str = "This device's SNMP credential profile could not be read just now. Try the walk again in a moment.";
/// `SNMP_WALK_ALREADY_RUNNING_MESSAGE`.
pub const SNMP_WALK_ALREADY_RUNNING_MESSAGE: &str =
    "This device is already being walked. Wait for that walk to finish, then walk it again.";
/// `SNMP_WALK_PROBE_UPGRADE_MESSAGE`.
pub const SNMP_WALK_PROBE_UPGRADE_MESSAGE: &str = "This device's probe runs a version that cannot walk SNMP. Update the probe to the latest version, then walk again.";
/// `SNMP_WALK_CONTEXT_PROBE_UPGRADE_MESSAGE`.
pub const SNMP_WALK_CONTEXT_PROBE_UPGRADE_MESSAGE: &str = "This device is polled in an SNMPv3 context, which its probe's version does not support: it would walk the agent's default context instead. Update the probe to the latest version, then walk again.";

/// `ProbeService.isProbeAttachableToProject`'s refusal.
pub const PROBE_NOT_ATTACHABLE_MESSAGE: &str =
    "Probe not found or it does not belong to this project.";

/// What a finished run writes, which a new diagnostic never starts with: only the probe's
/// report writes them, and the dashboard reads Completed as "there is a result to show".
const RESULT_COLUMNS: &[&str] = &[
    "statusMessage",
    "pingResult",
    "traceRouteResult",
    "snmpWalkResult",
    "startedAt",
    "completedAt",
];

/// Where a walk starts: meaningless on a ping or a traceroute.
const SNMP_WALK_START_COLUMNS: &[&str] = &["snmpWalkRootOid", "snmpWalkAfterOid"];

const DEVICE_KEYS: &[&str] = &["networkDeviceId", "networkDevice"];
const PROBE_KEYS: &[&str] = &["probeId", "probe"];
const PROJECT_KEYS: &[&str] = &["projectId", "project"];

fn text<'a>(row: &'a PgRow, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

fn id_of(row: &PgRow, key: &str) -> Option<String> {
    row.get(key).and_then(relation_id::read)
}

/// `SnmpOidListUtil.normalizeOid`: trimmed, without a leading dot.
fn normalize_oid(oid: &str) -> &str {
    let trimmed = js::trim(oid);
    trimmed.strip_prefix('.').unwrap_or(trimmed)
}

/// `SnmpOidListUtil.isValidOid`: dotted numbers, two arcs at least.
fn is_valid_oid(oid: &str) -> bool {
    let arcs: Vec<&str> = oid.split('.').collect();
    arcs.len() >= 2
        && arcs
            .iter()
            .all(|arc| !arc.is_empty() && arc.bytes().all(|b| b.is_ascii_digit()))
}

/// Where a walk starts and what it continues after, as the server stores them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnmpWalkStart {
    pub root_oid: String,
    pub after_oid: Option<String>,
}

/// `SnmpWalkResultUtil.resolveStart`: no starting OID walks everything, a leading dot is
/// dropped, and a MIB name or anything else that is not a numeric OID is refused; an OID to
/// continue after must sit inside the subtree, and one equal to the root continues nothing.
pub fn resolve_walk_start(
    root_oid: Option<&Value>,
    after_oid: Option<&Value>,
) -> Result<SnmpWalkStart, &'static str> {
    let as_text = |value: Option<&Value>| match value {
        Some(Value::String(text)) => text.clone(),
        Some(value) if !js::is_falsy(Some(value)) => js::to_string(value),
        _ => String::new(),
    };
    let requested_root = as_text(root_oid);
    let requested_root = normalize_oid(&requested_root);
    let root = if requested_root.is_empty() {
        SNMP_WALK_DEFAULT_ROOT_OID
    } else {
        requested_root
    };
    if !is_valid_oid(root) || js::length(root) > SNMP_WALK_MAX_OID_LENGTH {
        return Err(SNMP_WALK_INVALID_ROOT_MESSAGE);
    }
    let requested_after = as_text(after_oid);
    let after = normalize_oid(&requested_after);
    if after.is_empty() || after == root {
        return Ok(SnmpWalkStart {
            root_oid: root.to_string(),
            after_oid: None,
        });
    }
    let within = after == root || after.starts_with(&format!("{root}."));
    if !is_valid_oid(after) || js::length(after) > SNMP_WALK_MAX_OID_LENGTH || !within {
        return Err(SNMP_WALK_INVALID_AFTER_MESSAGE);
    }
    Ok(SnmpWalkStart {
        root_oid: root.to_string(),
        after_oid: Some(after.to_string()),
    })
}

/// `isNonEmptyCredential`.
fn is_credential(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !js::trim(text).is_empty())
}

/// `SnmpCredentialUtil.hasUsableCredentials`: an SNMPv3 user (or the legacy v3 object's), or a
/// community string for v1 and v2c.
fn has_usable_credentials(carrier: &PgRow) -> bool {
    let version = text(carrier, "snmpVersion").map(|v| js::trim(v).to_lowercase());
    let is_v3 = matches!(version.as_deref(), Some("3" | "v3"));
    if is_v3 {
        return is_credential(carrier.get("snmpV3Username"))
            || is_credential(
                carrier
                    .get("snmpV3Auth")
                    .and_then(|auth| auth.get("username")),
            );
    }
    is_credential(carrier.get("snmpCommunityString"))
}

/// The device columns a walk's credentials are resolved from
/// (`NetworkDeviceHydrationUtil.snmpConfigSelect`, what the check reads of it).
const DEVICE_CREDENTIAL_COLUMNS: &[&str] = &[
    "siteId",
    "snmpCredentialProfileId",
    "snmpVersion",
    "snmpCommunityString",
    "snmpV3Username",
    "snmpV3Auth",
];

/// A credential profile's columns the check reads.
const PROFILE_COLUMNS: &[&str] = &[
    "_id",
    "projectId",
    "snmpVersion",
    "snmpCommunityString",
    "snmpV3Username",
];

async fn find_one(
    ctx: HookContext<'_>,
    table_name: &str,
    query: Value,
    columns: &[&str],
) -> Result<Option<PgRow>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("{table_name} table metadata missing.")))?;
    let query = query.as_object().cloned().unwrap_or_default();
    let select = select_of(columns);
    let found = ctx
        .service
        .find_by(
            table,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

/// `NetworkDeviceHydrationUtil.resolveSnmpCredentials`, for one device, as a walk asks it:
/// whether the device is polled over SNMP - its own columns, the credential profile it names,
/// or the one its site names, each profile only when it is the device's project's - and `Err`
/// when a profile or site could not be read just now.
async fn walks_over_snmp(ctx: HookContext<'_>, device: &PgRow) -> Result<bool, ()> {
    if has_usable_credentials(device) {
        return Ok(true);
    }
    let project = id_of(device, "projectId");
    let device_profile = id_of(device, "snmpCredentialProfileId");
    let site = id_of(device, "siteId");
    if device_profile.is_none() && site.is_none() {
        return Ok(false);
    }
    let site_profile = match &site {
        Some(site) => find_one(
            ctx,
            "NetworkSite",
            json!({ "_id": site }),
            &["_id", "snmpCredentialProfileId"],
        )
        .await
        .map_err(|_| ())?
        .and_then(|site| id_of(&site, "snmpCredentialProfileId")),
        None => None,
    };
    for profile in [device_profile, site_profile].into_iter().flatten() {
        let found = find_one(
            ctx,
            "NetworkSnmpCredentialProfile",
            json!({ "_id": profile }),
            PROFILE_COLUMNS,
        )
        .await
        .map_err(|_| ())?;
        let same_project = |profile: &PgRow| id_of(profile, "projectId") == project;
        if found
            .as_ref()
            .is_some_and(|profile| same_project(profile) && has_usable_credentials(profile))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `checkDeviceCanBeWalked`: a device can be walked when it has SNMP credentials somewhere in
/// its chain, and when no other walk of it is running - a walk is a burst against a production
/// device's agent. A walk counts as running while it is Pending or In Progress and younger than
/// three minutes, so one whose probe died stops blocking the device on its own.
async fn check_device_can_be_walked(
    ctx: HookContext<'_>,
    device_id: &str,
    device: &PgRow,
) -> Result<(), DbError> {
    match walks_over_snmp(ctx, device).await {
        Err(()) => {
            return Err(DbError::BadData(
                SNMP_WALK_CREDENTIALS_UNREADABLE_MESSAGE.to_string(),
            ))
        }
        Ok(false) => {
            return Err(DbError::BadData(
                SNMP_WALK_NO_CREDENTIALS_MESSAGE.to_string(),
            ))
        }
        Ok(true) => {}
    }
    let since = Utc::now() - ChronoDuration::minutes(SNMP_WALK_RUNNING_WINDOW_IN_MINUTES);
    let query = json!({
        "networkDeviceId": device_id,
        "diagnosticType": SNMP_WALK,
        "status": { "_type": "Includes", "value": [PENDING, IN_PROGRESS] },
        "createdAt": { "_type": "GreaterThanOrEqual", "value": since.to_rfc3339() },
    });
    let running = ctx
        .service
        .count_by(
            ctx.table,
            query.as_object().cloned().unwrap_or_default(),
            Some(1),
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    if running.count > 0 {
        return Err(DbError::BadData(
            SNMP_WALK_ALREADY_RUNNING_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Refusal message when a diagnostic targets a restricted/private address through a global probe.
pub const GLOBAL_PROBE_TARGET_NOT_ALLOWED_MESSAGE: &str =
    "Global probes cannot run diagnostics against private, loopback, or cloud metadata addresses. Assign a private probe on that network instead.";

/// Validates a `NetworkDeviceDiagnostic` target hostname when the assigned probe is a global probe.
///
/// Always refuses forbidden addresses/hostnames (loopback, link-local, IMDS, `localhost`,
/// `metadata.google.internal`, `KUBERNETES_SERVICE_HOST`, multicast/reserved) on any global probe,
/// and additionally refuses private-tier addresses/hostnames (RFC 1918, CGNAT, ULA,
/// `*.cluster.local`, `*.svc`, single-label dotless names) when `is_billing_enabled` is true
/// (multi-tenant cloud global probes where `PROBE_ALLOW_PRIVATE_NETWORK_MONITORS` is always false).
pub fn validate_global_probe_diagnostic_host(
    hostname: &str,
    is_billing_enabled: bool,
) -> Result<(), &'static str> {
    let bare = hostname
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    if bare.is_empty() {
        return Ok(());
    }
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return match classify_ip(ip) {
            AddressTier::Public => Ok(()),
            AddressTier::Private if !is_billing_enabled => Ok(()),
            AddressTier::Private | AddressTier::Forbidden => {
                Err(GLOBAL_PROBE_TARGET_NOT_ALLOWED_MESSAGE)
            }
        };
    }
    if is_forbidden_hostname(bare) {
        return Err(GLOBAL_PROBE_TARGET_NOT_ALLOWED_MESSAGE);
    }
    if is_billing_enabled && is_private_hostname(bare) {
        return Err(GLOBAL_PROBE_TARGET_NOT_ALLOWED_MESSAGE);
    }
    Ok(())
}

/// Whether `probe` is a global one. Such a probe has no project: one that has is that project's
/// own, whatever it is marked as.
async fn is_global_probe(ctx: HookContext<'_>, probe: &str) -> Result<bool, DbError> {
    let query = json!({ "_id": probe, "isGlobalProbe": true, "projectId": { "_type": "IsNull" } });
    let found = find_one(ctx, "Probe", query, &["_id"]).await?;
    Ok(found.is_some())
}

/// `ProbeService.isProbeAttachableToProject`: returns `Some(is_global_probe)` when `probe` is
/// either a global probe or belongs to `project`, and `None` otherwise.
async fn find_attachable_probe_is_global(
    ctx: HookContext<'_>,
    probe: &str,
    project: &str,
) -> Result<Option<bool>, DbError> {
    if is_global_probe(ctx, probe).await? {
        return Ok(Some(true));
    }
    if find_one(
        ctx,
        "Probe",
        json!({ "_id": probe, "projectId": project }),
        &["_id"],
    )
    .await?
    .is_some()
    {
        return Ok(Some(false));
    }
    Ok(None)
}

/// The hooks of `NetworkDeviceDiagnostic`.
#[derive(Clone, Default)]
pub struct NetworkDeviceDiagnosticHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for NetworkDeviceDiagnosticHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetworkDeviceDiagnosticHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl NetworkDeviceDiagnosticHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for NetworkDeviceDiagnosticHooks {
    /// Fills in everything the probe needs from the device, and refuses anything it could not
    /// run. The device is read as OneUptime and held to the caller's project by hand: a device of
    /// another project answers exactly as one that does not exist.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let device_id = relation_id::read_consistent(data, DEVICE_KEYS, "Network Device")?
            .ok_or_else(|| {
                DbError::BadData("Network Device is required to run a diagnostic.".to_string())
            })?;
        let diagnostic_type = data
            .get("diagnosticType")
            .and_then(Value::as_str)
            .filter(|kind| DIAGNOSTIC_TYPES.contains(kind))
            .ok_or_else(|| {
                DbError::BadData(format!(
                    "Diagnostic type must be one of: {}.",
                    DIAGNOSTIC_TYPES.join(", ")
                ))
            })?;
        let is_walk = diagnostic_type == SNMP_WALK;
        let caller_project = relation_id::read_consistent(data, PROJECT_KEYS, "Project")?
            .or_else(|| create_by.props.normalized_tenant_id());
        // Where a walk starts, checked before anything is read: a MIB name or an OID outside the
        // subtree is the caller's to fix, whatever the device.
        let walk_start = if is_walk {
            Some(
                resolve_walk_start(data.get("snmpWalkRootOid"), data.get("snmpWalkAfterOid"))
                    .map_err(|message| DbError::BadData(message.to_string()))?,
            )
        } else {
            None
        };
        let mut columns = vec!["_id", "projectId", "hostname", "probeId", "isArchived"];
        if is_walk {
            columns.extend_from_slice(DEVICE_CREDENTIAL_COLUMNS);
        }
        let device = find_one(ctx, "NetworkDevice", json!({ "_id": device_id }), &columns).await?;
        let device_project = device
            .as_ref()
            .and_then(|device| id_of(device, "projectId"));
        let Some(device) = device.filter(|_| match (&caller_project, &device_project) {
            (Some(caller), Some(owner)) => caller.eq_ignore_ascii_case(owner),
            _ => true,
        }) else {
            return Err(DbError::BadData("Network Device not found.".to_string()));
        };
        if device.get("isArchived") == Some(&Value::Bool(true)) {
            return Err(DbError::BadData(
                "This device is archived. Restore it to run diagnostics.".to_string(),
            ));
        }
        let hostname = text(&device, "hostname").map(js::trim).unwrap_or_default();
        if hostname.is_empty() {
            return Err(DbError::BadData(
                "This device has no hostname or IP address to reach.".to_string(),
            ));
        }
        let hostname = hostname.to_string();
        let project = device_project.or(caller_project);
        let named_probe = relation_id::read_consistent(data, PROBE_KEYS, "Probe")?;
        let probe = named_probe
            .clone()
            .or_else(|| id_of(&device, "probeId"))
            .ok_or_else(|| {
                DbError::BadData(
                    "This device has no probe assigned. Assign one under Device → Settings and try again."
                        .to_string(),
                )
            })?;
        // A probe the caller names arrives from the browser and would read the device's
        // hostname: it must be one the project may use, failing closed without a project.
        let runs_on_global_probe = if let Some(named_probe) = &named_probe {
            match &project {
                Some(project) => find_attachable_probe_is_global(ctx, named_probe, project)
                    .await?
                    .ok_or_else(|| DbError::BadData(PROBE_NOT_ATTACHABLE_MESSAGE.to_string()))?,
                None => return Err(DbError::BadData(PROBE_NOT_ATTACHABLE_MESSAGE.to_string())),
            }
        } else {
            is_global_probe(ctx, &probe).await?
        };
        if runs_on_global_probe {
            validate_global_probe_diagnostic_host(&hostname, ctx.service.rbac().is_billing_enabled)
                .map_err(|message| DbError::BadData(message.to_string()))?;
        }
        if is_walk {
            check_device_can_be_walked(ctx, &device_id, &device).await?;
        }
        if let Some(project) = project.filter(|_| !data.contains_key("projectId")) {
            data.insert("projectId".to_string(), Value::String(project));
        }
        // The relation spellings go now the checked ids sit in their columns.
        data.remove("project");
        relation_id::stamp(data, DEVICE_KEYS, Some(device_id.as_str()));
        relation_id::stamp(data, PROBE_KEYS, Some(probe.as_str()));
        data.insert("hostname".to_string(), Value::String(hostname));
        data.insert("status".to_string(), Value::String(PENDING.to_string()));
        for column in RESULT_COLUMNS {
            data.remove(*column);
        }
        match walk_start {
            Some(start) => {
                data.insert("snmpWalkRootOid".to_string(), Value::String(start.root_oid));
                match start.after_oid {
                    Some(after) => {
                        data.insert("snmpWalkAfterOid".to_string(), Value::String(after));
                    }
                    None => {
                        data.remove("snmpWalkAfterOid");
                    }
                }
            }
            None => {
                for column in SNMP_WALK_START_COLUMNS {
                    data.remove(*column);
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    /// The probe hears of the diagnostic within seconds: its pending-work hint says there is
    /// work (#12300).
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(cache), Some(probe)) = (&self.cache, id_of(&created, "probeId")) {
            probe_pending_work::mark_pending(
                cache.as_ref(),
                &probe,
                feature::NETWORK_DEVICE_DIAGNOSTICS,
            )
            .await;
        }
        Ok(created)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(root: Value, after: Value) -> Result<SnmpWalkStart, &'static str> {
        resolve_walk_start(Some(&root), Some(&after))
    }

    #[test]
    fn a_walk_starts_where_node_starts_it() {
        assert_eq!(
            start(Value::Null, Value::Null),
            Ok(SnmpWalkStart {
                root_oid: "1.3.6.1".to_string(),
                after_oid: None
            })
        );
        assert_eq!(
            start(json!(" .1.3.6.1.2.1.2 "), json!("1.3.6.1.2.1.2.2.1.10")),
            Ok(SnmpWalkStart {
                root_oid: "1.3.6.1.2.1.2".to_string(),
                after_oid: Some("1.3.6.1.2.1.2.2.1.10".to_string())
            })
        );
        assert_eq!(
            start(json!("1.3.6.1.2.1"), json!(".1.3.6.1.2.1")),
            Ok(SnmpWalkStart {
                root_oid: "1.3.6.1.2.1".to_string(),
                after_oid: None
            })
        );
        assert_eq!(
            start(json!("IF-MIB::ifTable"), Value::Null),
            Err(SNMP_WALK_INVALID_ROOT_MESSAGE)
        );
        assert_eq!(
            start(json!("1"), Value::Null),
            Err(SNMP_WALK_INVALID_ROOT_MESSAGE)
        );
        assert_eq!(
            start(json!("1.3.6.1.2.1.2"), json!("1.3.6.1.4.1.9")),
            Err(SNMP_WALK_INVALID_AFTER_MESSAGE)
        );
    }

    #[test]
    fn credentials_are_usable_as_node_reads_them() {
        let carrier = |value: Value| value.as_object().cloned().unwrap_or_default();
        assert!(has_usable_credentials(&carrier(
            json!({ "snmpCommunityString": "public" })
        )));
        assert!(!has_usable_credentials(&carrier(
            json!({ "snmpCommunityString": "  " })
        )));
        assert!(!has_usable_credentials(&carrier(
            json!({ "snmpVersion": "V3", "snmpCommunityString": "public" })
        )));
        assert!(has_usable_credentials(&carrier(
            json!({ "snmpVersion": "3", "snmpV3Username": "ops" })
        )));
        assert!(has_usable_credentials(&carrier(
            json!({ "snmpVersion": "v3", "snmpV3Auth": { "username": "ops" } })
        )));
    }

    #[test]
    fn global_probe_diagnostic_host_refuses_forbidden_and_cloud_private_targets() {
        // Forbidden targets are always refused on global probes (self-hosted and cloud alike).
        for host in [
            "127.0.0.1",
            "::1",
            "[::1]",
            "169.254.169.254",
            "::ffff:169.254.169.254",
            "::ffff:127.0.0.1",
            "100.100.100.200",
            "168.63.129.16",
            "0.0.0.0",
            "fe80::1",
            "localhost",
            "metadata.google.internal",
            "host.docker.internal",
        ] {
            assert_eq!(
                validate_global_probe_diagnostic_host(host, false),
                Err(GLOBAL_PROBE_TARGET_NOT_ALLOWED_MESSAGE),
                "self-hosted global probe must refuse forbidden host {host}"
            );
            assert_eq!(
                validate_global_probe_diagnostic_host(host, true),
                Err(GLOBAL_PROBE_TARGET_NOT_ALLOWED_MESSAGE),
                "cloud global probe must refuse forbidden host {host}"
            );
        }

        // Private targets are refused on multi-tenant cloud global probes (billing_enabled=true)
        // while deferred to the probe's PROBE_ALLOW_PRIVATE_NETWORK_MONITORS policy on self-hosted.
        for host in [
            "10.0.0.5",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "fc00::1",
            "kubernetes.default.svc.cluster.local",
            "redis.svc",
            "oneuptime-postgresql",
        ] {
            assert_eq!(
                validate_global_probe_diagnostic_host(host, true),
                Err(GLOBAL_PROBE_TARGET_NOT_ALLOWED_MESSAGE),
                "cloud global probe must refuse private host {host}"
            );
            assert_eq!(
                validate_global_probe_diagnostic_host(host, false),
                Ok(()),
                "self-hosted global probe defers private host {host} to probe-side SSRF policy"
            );
        }

        // Public targets pass.
        for host in ["8.8.8.8", "93.184.216.34", "router.example.com"] {
            assert_eq!(validate_global_probe_diagnostic_host(host, true), Ok(()));
            assert_eq!(validate_global_probe_diagnostic_host(host, false), Ok(()));
        }
    }

    #[tokio::test]
    async fn walks_over_snmp_resolves_device_site_and_rejects_cross_project_profiles(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let p1 = uuid::Uuid::new_v4();
        let p2 = uuid::Uuid::new_v4();
        for (pid, name, slug) in [(p1, "SNMP P1", "snmp-p1"), (p2, "SNMP P2", "snmp-p2")] {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $3, 1)"#,
            )
            .bind(pid)
            .bind(name)
            .bind(format!("{slug}-{}", &pid.to_string()[..8]))
            .execute(&pool)
            .await?;
        }
        let prof_p1 = uuid::Uuid::new_v4();
        let prof_p2 = uuid::Uuid::new_v4();
        for (id, pid, name) in [(prof_p1, p1, "P1 Creds"), (prof_p2, p2, "P2 Creds")] {
            sqlx::query(
                r#"INSERT INTO "NetworkSnmpCredentialProfile" (
                       "_id", "projectId", "name", "snmpVersion", "snmpCommunityString", "version"
                   ) VALUES ($1, $2, $3, '2c', 'public-ro', 1)"#,
            )
            .bind(id)
            .bind(pid)
            .bind(name)
            .execute(&pool)
            .await?;
        }
        let site_id = uuid::Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkSite" (
                   "_id", "projectId", "name", "slug", "snmpCredentialProfileId",
                   "healthRollupPolicy", "nextRollupDueAt", "offlineThresholdPercent",
                   "shouldAlertWhenUnhealthy", "version"
               ) VALUES ($1, $2, 'DC1', 'dc1-walk', $3, 'AnyUnhealthy', now(), 50, false, 1)"#,
        )
        .bind(site_id)
        .bind(p1)
        .bind(prof_p1)
        .execute(&pool)
        .await?;

        let svc = ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        );
        let table = find_table("NetworkDeviceDiagnostic").ok_or("missing table")?;
        let ctx = HookContext {
            service: &svc,
            table,
        };

        // 1. No credentials, no profile, no site -> false.
        let bare = PgRow::from_iter([("projectId".into(), json!(p1.to_string()))]);
        assert_eq!(walks_over_snmp(ctx, &bare).await, Ok(false));

        // 2. Profile from another project -> false (cross-project isolation!).
        let foreign = PgRow::from_iter([
            ("projectId".into(), json!(p1.to_string())),
            ("snmpCredentialProfileId".into(), json!(prof_p2.to_string())),
        ]);
        assert_eq!(walks_over_snmp(ctx, &foreign).await, Ok(false));

        // 3. Site's profile in the same project -> true.
        let via_site = PgRow::from_iter([
            ("projectId".into(), json!(p1.to_string())),
            ("siteId".into(), json!(site_id.to_string())),
        ]);
        assert_eq!(walks_over_snmp(ctx, &via_site).await, Ok(true));

        // 4. Device's own profile in the same project -> true.
        let via_device = PgRow::from_iter([
            ("projectId".into(), json!(p1.to_string())),
            ("snmpCredentialProfileId".into(), json!(prof_p1.to_string())),
        ]);
        assert_eq!(walks_over_snmp(ctx, &via_device).await, Ok(true));
        Ok(())
    }
}
