//! XAPI message catalog and perfmon ALARM body parser
//! (`Common/Types/XcpNg/XcpNgMessageCatalog.ts` and `readXcpNgAlarmBody` in
//! `Common/Utils/XcpNg/XenOrchestraRest.ts` at `9d77202ce4e`).

use serde::{Deserialize, Serialize};

/// Most severe XAPI priority (`1` = Critical).
pub const XCP_NG_MOST_SEVERE_PRIORITY: u8 = 1;
/// Least severe XAPI priority (`5` = Informational).
pub const XCP_NG_LEAST_SEVERE_PRIORITY: u8 = 5;
/// Priorities `1..=3` alert through XCP-ng alert templates.
pub const XCP_NG_ALERTING_PRIORITY_MAX: u8 = 3;
/// Priorities `1..=4` land on the pool's feed; `5` stays in Logs only.
pub const XCP_NG_FEED_PRIORITY_MAX: u8 = 4;
/// Fallback priority for message names outside XAPI's catalog (feed, no alert).
pub const XCP_NG_UNKNOWN_MESSAGE_PRIORITY: u8 = 4;
/// Default perfmon `alarm_priority` when Xen Orchestra omits priority.
pub const XCP_NG_PERFMON_ALARM_PRIORITY: u8 = 3;
/// Maximum message body scanned when parsing perfmon ALARM XML (`XO_MAX_MESSAGE_BODY_LENGTH`).
pub const XO_MAX_MESSAGE_BODY_LENGTH: usize = 2000;

/// Which alert template a message belongs to (`xcp_ng.message.alert`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum XcpNgMessageAlert {
    #[serde(rename = "vm_crashed")]
    VmCrashed,
    #[serde(rename = "ha_host_failed")]
    HaHostFailed,
    #[serde(rename = "ha_statefile_lost")]
    HaStatefileLost,
    #[serde(rename = "ha_protected_vm_restart_failed")]
    HaProtectedVmRestartFailed,
    #[serde(rename = "pbd_plug_failed")]
    PbdPlugFailed,
    #[serde(rename = "sr_gc_no_space")]
    StorageGcNoSpace,
    #[serde(rename = "pool_master_changed")]
    PoolMasterChanged,
    #[serde(rename = "other_alarm")]
    OtherAlarm,
    #[serde(rename = "none")]
    None,
}

impl XcpNgMessageAlert {
    /// Wire / log-attribute string value (byte-equal to `XcpNgMessageAlert` in Node).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VmCrashed => "vm_crashed",
            Self::HaHostFailed => "ha_host_failed",
            Self::HaStatefileLost => "ha_statefile_lost",
            Self::HaProtectedVmRestartFailed => "ha_protected_vm_restart_failed",
            Self::PbdPlugFailed => "pbd_plug_failed",
            Self::StorageGcNoSpace => "sr_gc_no_space",
            Self::PoolMasterChanged => "pool_master_changed",
            Self::OtherAlarm => "other_alarm",
            Self::None => "none",
        }
    }

    /// Parses a stored alert string defensively.
    pub fn from_wire(value: &str) -> Self {
        match value {
            "vm_crashed" => Self::VmCrashed,
            "ha_host_failed" => Self::HaHostFailed,
            "ha_statefile_lost" => Self::HaStatefileLost,
            "ha_protected_vm_restart_failed" => Self::HaProtectedVmRestartFailed,
            "pbd_plug_failed" => Self::PbdPlugFailed,
            "sr_gc_no_space" => Self::StorageGcNoSpace,
            "pool_master_changed" => Self::PoolMasterChanged,
            "other_alarm" => Self::OtherAlarm,
            _ => Self::None,
        }
    }
}

/// Object scope / type a message is about (`xcp_ng.object.type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum XcpNgMessageObjectType {
    #[serde(rename = "pool")]
    Pool,
    #[serde(rename = "host")]
    Host,
    #[serde(rename = "vm")]
    Vm,
    #[serde(rename = "sr")]
    StorageRepository,
    #[serde(rename = "vdi")]
    Vdi,
    #[serde(rename = "other")]
    Other,
    #[serde(rename = "unknown")]
    Unknown,
}

impl XcpNgMessageObjectType {
    /// Wire / log-attribute string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pool => "pool",
            Self::Host => "host",
            Self::Vm => "vm",
            Self::StorageRepository => "sr",
            Self::Vdi => "vdi",
            Self::Other => "other",
            Self::Unknown => "unknown",
        }
    }

    /// Human label used when an object UUID is not present in stored inventory.
    pub const fn fallback_label(self) -> &'static str {
        match self {
            Self::Pool => "Pool",
            Self::Host => "Host",
            Self::Vm => "VM",
            Self::StorageRepository => "Storage repository",
            Self::Vdi => "Virtual disk",
            Self::Other | Self::Unknown => "Object",
        }
    }
}

/// Resolved classification of an XAPI message (`XcpNgMessageDefinition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgMessageDefinition {
    pub priority: u8,
    pub object_type: XcpNgMessageObjectType,
    pub title: String,
    pub alert: XcpNgMessageAlert,
}

#[derive(Debug, Clone, Copy)]
struct CatalogEntry {
    priority: u8,
    object_type: XcpNgMessageObjectType,
    title: &'static str,
    alert: Option<XcpNgMessageAlert>,
}

const fn entry(
    priority: u8,
    object_type: XcpNgMessageObjectType,
    title: &'static str,
) -> CatalogEntry {
    CatalogEntry {
        priority,
        object_type,
        title,
        alert: None,
    }
}

const fn entry_alert(
    priority: u8,
    object_type: XcpNgMessageObjectType,
    title: &'static str,
    alert: XcpNgMessageAlert,
) -> CatalogEntry {
    CatalogEntry {
        priority,
        object_type,
        title,
        alert: Some(alert),
    }
}

fn look_up_core(name: &str) -> Option<CatalogEntry> {
    match name {
        // --- High availability ---
        "HA_STATEFILE_LOST" => Some(entry_alert(
            2,
            XcpNgMessageObjectType::Host,
            "HA lost its state file",
            XcpNgMessageAlert::HaStatefileLost,
        )),
        "HA_HEARTBEAT_APPROACHING_TIMEOUT" => Some(entry(
            5,
            XcpNgMessageObjectType::Host,
            "HA heartbeat is close to timing out",
        )),
        "HA_STATEFILE_APPROACHING_TIMEOUT" => Some(entry(
            5,
            XcpNgMessageObjectType::Host,
            "HA state file is close to timing out",
        )),
        "HA_XAPI_HEALTHCHECK_APPROACHING_TIMEOUT" => Some(entry(
            5,
            XcpNgMessageObjectType::Host,
            "HA's XAPI health check is close to timing out",
        )),
        "HA_NETWORK_BONDING_ERROR" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "HA network bond error",
        )),
        "HA_POOL_OVERCOMMITTED" => Some(entry(
            3,
            XcpNgMessageObjectType::Pool,
            "HA is overcommitted",
        )),
        "HA_POOL_DROP_IN_PLAN_EXISTS_FOR" => Some(entry(
            3,
            XcpNgMessageObjectType::Pool,
            "HA can tolerate fewer host failures",
        )),
        "HA_PROTECTED_VM_RESTART_FAILED" => Some(entry_alert(
            2,
            XcpNgMessageObjectType::Vm,
            "HA could not restart a protected VM",
            XcpNgMessageAlert::HaProtectedVmRestartFailed,
        )),
        "HA_HOST_FAILED" => Some(entry_alert(
            3,
            XcpNgMessageObjectType::Host,
            "HA lost a host",
            XcpNgMessageAlert::HaHostFailed,
        )),
        "HA_HOST_WAS_FENCED" => Some(entry(4, XcpNgMessageObjectType::Host, "HA fenced a host")),

        // --- Pool metadata, networking, QoS ---
        "METADATA_LUN_HEALTHY" => Some(entry(
            4,
            XcpNgMessageObjectType::Pool,
            "The metadata LUN is healthy again",
        )),
        "METADATA_LUN_BROKEN" => Some(entry(
            3,
            XcpNgMessageObjectType::Pool,
            "The metadata LUN is broken",
        )),
        "IP_CONFIGURED_PIF_CAN_UNPLUG" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "A network interface with an IP address can be unplugged",
        )),
        "VIF_QOS_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Vm,
            "A VM's network QoS could not be applied",
        )),
        "VBD_QOS_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Vm,
            "A VM's disk QoS could not be applied",
        )),
        "VCPU_QOS_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Vm,
            "A VM's CPU QoS could not be applied",
        )),
        "BOND_STATUS_CHANGED" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "A network bond changed status",
        )),
        "MULTIPATH_PERIODIC_ALERT" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "Storage paths are down",
        )),

        // --- VM lifecycle ---
        "VM_STARTED" => Some(entry(5, XcpNgMessageObjectType::Vm, "VM started")),
        "VM_SHUTDOWN" => Some(entry(5, XcpNgMessageObjectType::Vm, "VM shut down")),
        "VM_REBOOTED" => Some(entry(5, XcpNgMessageObjectType::Vm, "VM rebooted")),
        "VM_MIGRATED" => Some(entry(5, XcpNgMessageObjectType::Vm, "VM migrated")),
        "VM_SNAPSHOTTED" => Some(entry(5, XcpNgMessageObjectType::Vm, "VM snapshotted")),
        "VM_SNAPSHOT_REVERTED" => Some(entry(
            5,
            XcpNgMessageObjectType::Vm,
            "VM reverted to a snapshot",
        )),
        "VM_CHECKPOINTED" => Some(entry(5, XcpNgMessageObjectType::Vm, "VM checkpointed")),
        "VM_SUSPENDED" => Some(entry(5, XcpNgMessageObjectType::Vm, "VM suspended")),
        "VM_RESUMED" => Some(entry(5, XcpNgMessageObjectType::Vm, "VM resumed")),
        "VM_PAUSED" => Some(entry(5, XcpNgMessageObjectType::Vm, "VM paused")),
        "VM_UNPAUSED" => Some(entry(5, XcpNgMessageObjectType::Vm, "VM unpaused")),
        "VM_CLONED" => Some(entry(5, XcpNgMessageObjectType::Vm, "VM cloned")),
        "VM_SECURE_BOOT_FAILED" => Some(entry(
            5,
            XcpNgMessageObjectType::Vm,
            "VM failed Secure Boot",
        )),
        "VM_CRASHED" => Some(entry_alert(
            2,
            XcpNgMessageObjectType::Vm,
            "VM crashed",
            XcpNgMessageAlert::VmCrashed,
        )),

        // --- Hosts ---
        "HOST_SYNC_DATA_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "A host could not sync its data",
        )),
        "HOST_CLOCK_SKEW_DETECTED" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "A host's clock is out of step with the pool master",
        )),
        "HOST_CLOCK_WENT_BACKWARDS" => Some(entry(
            1,
            XcpNgMessageObjectType::Host,
            "A host's clock went backwards",
        )),
        "POOL_MASTER_TRANSITION" => Some(entry_alert(
            4,
            XcpNgMessageObjectType::Host,
            "The pool master changed",
            XcpNgMessageAlert::PoolMasterChanged,
        )),
        "HOST_CPU_FEATURES_DOWN" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "A host lost CPU features",
        )),
        "HOST_CPU_FEATURES_UP" => Some(entry(
            5,
            XcpNgMessageObjectType::Host,
            "A host gained CPU features",
        )),
        "POOL_CPU_FEATURES_DOWN" => Some(entry(
            5,
            XcpNgMessageObjectType::Pool,
            "The pool's CPU features dropped",
        )),
        "POOL_CPU_FEATURES_UP" => Some(entry(
            5,
            XcpNgMessageObjectType::Pool,
            "The pool's CPU features rose",
        )),
        "XAPI_STARTUP_BLOCKED_AS_VERSION_HIGHER_THAN_COORDINATOR" => Some(entry(
            2,
            XcpNgMessageObjectType::Host,
            "XAPI did not start: the host is newer than the pool master",
        )),
        "FAILED_LOGIN_ATTEMPTS" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "Failed sign-in attempts to XAPI",
        )),
        "TLS_VERIFICATION_EMERGENCY_DISABLED" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "TLS verification was switched off in an emergency",
        )),
        "PERIODIC_UPDATE_SYNC_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Pool,
            "The update sync failed",
        )),

        // --- Storage ---
        "PBD_PLUG_FAILED_ON_SERVER_START" => Some(entry_alert(
            3,
            XcpNgMessageObjectType::Host,
            "Storage failed to plug when a host started",
            XcpNgMessageAlert::PbdPlugFailed,
        )),
        "SM_GC_NO_SPACE" => Some(entry_alert(
            3,
            XcpNgMessageObjectType::StorageRepository,
            "Storage garbage collection has no space",
            XcpNgMessageAlert::StorageGcNoSpace,
        )),
        "VDI_CBT_METADATA_INCONSISTENT" => Some(entry(
            3,
            XcpNgMessageObjectType::Vdi,
            "A disk's change tracking metadata is inconsistent",
        )),
        "VDI_CBT_SNAPSHOT_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Vdi,
            "A disk's change tracking snapshot failed",
        )),
        "VDI_CBT_RESIZE_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Vdi,
            "A disk's change tracking resize failed",
        )),

        // --- Threshold alarms ---
        "ALARM" => Some(entry(
            XCP_NG_PERFMON_ALARM_PRIORITY,
            XcpNgMessageObjectType::Unknown,
            "Threshold alarm",
        )),

        // --- Workload balancing ---
        "WLB_CONSULTATION_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Pool,
            "Workload balancing could not be consulted",
        )),
        "WLB_OPTIMIZATION_ALERT" => Some(entry(
            3,
            XcpNgMessageObjectType::Pool,
            "Workload balancing has a recommendation",
        )),
        _ => None,
    }
}

fn look_up_operations(name: &str) -> Option<CatalogEntry> {
    match name {
        // --- External authentication ---
        "EXTAUTH_INIT_IN_HOST_FAILED" => Some(entry(
            2,
            XcpNgMessageObjectType::Host,
            "External authentication did not start on a host",
        )),
        "EXTAUTH_IN_POOL_IS_NON_HOMOGENEOUS" => Some(entry(
            2,
            XcpNgMessageObjectType::Pool,
            "External authentication differs across the pool",
        )),

        // --- Licences ---
        "LICENSE_DOES_NOT_SUPPORT_POOLING" => Some(entry(
            2,
            XcpNgMessageObjectType::Host,
            "The licence does not support pooling",
        )),
        "LICENSE_EXPIRES_SOON" => Some(entry(
            2,
            XcpNgMessageObjectType::Host,
            "The licence expires soon",
        )),
        "LICENSE_EXPIRED" => Some(entry(
            2,
            XcpNgMessageObjectType::Host,
            "The licence expired",
        )),
        "LICENSE_SERVER_CONNECTED" => Some(entry(
            4,
            XcpNgMessageObjectType::Host,
            "The licence server is reachable again",
        )),
        "LICENSE_SERVER_UNAVAILABLE" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "The licence server is unavailable",
        )),
        "GRACE_LICENSE" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "The host runs on a grace licence",
        )),
        "LICENSE_NOT_AVAILABLE" => Some(entry(
            2,
            XcpNgMessageObjectType::Host,
            "No licence is available",
        )),
        "LICENSE_SERVER_UNREACHABLE" => Some(entry(
            2,
            XcpNgMessageObjectType::Host,
            "The licence server is unreachable",
        )),
        "LICENSE_SERVER_VERSION_OBSOLETE" => Some(entry(
            2,
            XcpNgMessageObjectType::Host,
            "The licence server's version is obsolete",
        )),

        // --- PVS proxy ---
        "PVS_PROXY_NO_CACHE_SR_AVAILABLE" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A PVS proxy has no cache storage",
        )),
        "PVS_PROXY_SETUP_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A PVS proxy could not be set up",
        )),
        "PVS_PROXY_NO_SERVER_AVAILABLE" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A PVS proxy has no server",
        )),
        "PVS_PROXY_SR_OUT_OF_SPACE" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A PVS proxy's storage is out of space",
        )),

        // --- Snapshot schedules (VMSS) & VMPP ---
        "VMPP_SNAPSHOT_LOCK_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A protection policy could not take its snapshot lock",
        )),
        "VMPP_SNAPSHOT_SUCCEEDED" => Some(entry(
            5,
            XcpNgMessageObjectType::Other,
            "A protection policy took its snapshots",
        )),
        "VMPP_SNAPSHOT_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A protection policy's snapshot failed",
        )),
        "VMPP_ARCHIVE_LOCK_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A protection policy could not take its archive lock",
        )),
        "VMPP_ARCHIVE_FAILED_0" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A protection policy's archive failed",
        )),
        "VMPP_ARCHIVE_SUCCEEDED" => Some(entry(
            5,
            XcpNgMessageObjectType::Other,
            "A protection policy archived its snapshots",
        )),
        "VMPP_ARCHIVE_TARGET_MOUNT_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A protection policy could not mount its archive target",
        )),
        "VMPP_ARCHIVE_TARGET_UNMOUNT_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A protection policy could not unmount its archive target",
        )),
        "VMPP_LICENSE_ERROR" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A protection policy's licence does not allow it",
        )),
        "VMPP_XAPI_LOGON_FAILURE" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A protection policy could not sign in to XAPI",
        )),
        "VMPP_SNAPSHOT_MISSED_EVENT" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A protection policy missed a snapshot",
        )),
        "VMPP_ARCHIVE_MISSED_EVENT" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A protection policy missed an archive",
        )),
        "VMPP_SNAPSHOT_ARCHIVE_ALREADY_EXISTS" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A protection policy's archive already exists",
        )),
        "VMSS_SNAPSHOT_LOCK_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A snapshot schedule could not take its lock",
        )),
        "VMSS_SNAPSHOT_SUCCEEDED" => Some(entry(
            5,
            XcpNgMessageObjectType::Other,
            "A snapshot schedule took its snapshots",
        )),
        "VMSS_SNAPSHOT_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A snapshot schedule's snapshot failed",
        )),
        "VMSS_LICENSE_ERROR" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A snapshot schedule's licence does not allow it",
        )),
        "VMSS_XAPI_LOGON_FAILURE" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A snapshot schedule could not sign in to XAPI",
        )),
        "VMSS_SNAPSHOT_MISSED_EVENT" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "A snapshot schedule missed a snapshot",
        )),

        // --- Clustering ---
        "CLUSTER_QUORUM_APPROACHING_LOST" => Some(entry(
            2,
            XcpNgMessageObjectType::Pool,
            "The cluster is close to losing quorum",
        )),
        "CLUSTER_HOST_ENABLE_FAILED" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "A host could not join the cluster",
        )),
        "CLUSTER_HOST_FENCING" => Some(entry(
            2,
            XcpNgMessageObjectType::Host,
            "The cluster is fencing a host",
        )),
        "CLUSTER_HOST_LEAVING" => Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "A host is leaving the cluster",
        )),
        "CLUSTER_HOST_JOINING" => Some(entry(
            4,
            XcpNgMessageObjectType::Host,
            "A host is joining the cluster",
        )),

        // --- Certificates ---
        "HOST_SERVER_CERTIFICATE_EXPIRED" => Some(entry(
            1,
            XcpNgMessageObjectType::Host,
            "A host's TLS certificate expired",
        )),
        "HOST_INTERNAL_CERTIFICATE_EXPIRED" => Some(entry(
            1,
            XcpNgMessageObjectType::Host,
            "A host's internal certificate expired",
        )),
        "POOL_CA_CERTIFICATE_EXPIRED" => Some(entry(
            1,
            XcpNgMessageObjectType::Pool,
            "A CA certificate of the pool expired",
        )),
        "POOL_PINNED_CERTIFICATE_EXPIRED" => Some(entry(
            1,
            XcpNgMessageObjectType::Pool,
            "A pinned certificate of the pool expired",
        )),

        // --- Anti-affinity ---
        "ALL_RUNNING_VMS_IN_ANTI_AFFINITY_GRP_ON_SINGLE_HOST" => Some(entry(
            3,
            XcpNgMessageObjectType::Other,
            "An anti-affinity group's VMs all run on one host",
        )),
        _ => None,
    }
}

fn look_up(name: &str) -> Option<CatalogEntry> {
    if let Some(found) = look_up_core(name).or_else(|| look_up_operations(name)) {
        return Some(found);
    }

    const CERTIFICATE_EXPIRING: [(&str, XcpNgMessageObjectType, &str); 4] = [
        (
            "HOST_SERVER_CERTIFICATE_EXPIRING_",
            XcpNgMessageObjectType::Host,
            "A host's TLS certificate expires soon",
        ),
        (
            "HOST_INTERNAL_CERTIFICATE_EXPIRING_",
            XcpNgMessageObjectType::Host,
            "A host's internal certificate expires soon",
        ),
        (
            "POOL_CA_CERTIFICATE_EXPIRING_",
            XcpNgMessageObjectType::Pool,
            "A CA certificate of the pool expires soon",
        ),
        (
            "POOL_PINNED_CERTIFICATE_EXPIRING_",
            XcpNgMessageObjectType::Pool,
            "A pinned certificate of the pool expires soon",
        ),
    ];

    for (prefix, object_type, title) in CERTIFICATE_EXPIRING {
        if let Some(days) = name.strip_prefix(prefix) {
            let priority = match days {
                "30" => Some(3),
                "14" => Some(2),
                "07" => Some(1),
                _ => None,
            };
            if let Some(priority) = priority {
                return Some(entry(priority, object_type, title));
            }
        }
    }

    if name.starts_with("HOST_KERNEL_ENCOUNTERED_ERROR_") {
        return Some(entry(
            2,
            XcpNgMessageObjectType::Host,
            "A host's kernel hit an error",
        ));
    }
    if name.starts_with("HOST_KERNEL_ENCOUNTERED_WARNING_") {
        return Some(entry(
            3,
            XcpNgMessageObjectType::Host,
            "A host's kernel raised a warning",
        ));
    }

    None
}

/// Validates a priority as `1..=5`.
pub fn normalize_message_priority(value: Option<u8>) -> Option<u8> {
    value.filter(|&p| (XCP_NG_MOST_SEVERE_PRIORITY..=XCP_NG_LEAST_SEVERE_PRIORITY).contains(&p))
}

/// Converts an unknown XAPI message name like `"CUSTOM_PLUGIN_EVENT"` to `"Custom plugin event"`.
fn describe_unknown_name(name: &str) -> String {
    let words: Vec<&str> = name.split('_').filter(|part| !part.is_empty()).collect();
    if words.is_empty() {
        return "XAPI message".to_string();
    }
    let lowered = words.join(" ").to_lowercase();
    let mut chars = lowered.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "XAPI message".to_string(),
    }
}

/// Resolves the message definition from its name and optional XAPI-reported priority.
pub fn get_message_definition(name: &str, reported_priority: Option<u8>) -> XcpNgMessageDefinition {
    let upper = name.trim().to_ascii_uppercase();
    let known = look_up(&upper);
    let reported = normalize_message_priority(reported_priority);
    let priority = reported
        .or_else(|| known.map(|e| e.priority))
        .unwrap_or(XCP_NG_UNKNOWN_MESSAGE_PRIORITY);

    let alert = get_message_alert(known.and_then(|e| e.alert), priority);

    XcpNgMessageDefinition {
        priority,
        object_type: known.map_or(XcpNgMessageObjectType::Unknown, |e| e.object_type),
        title: known
            .map(|e| e.title.to_string())
            .unwrap_or_else(|| describe_unknown_name(&upper)),
        alert,
    }
}

/// Resolves the alert template bucket for a message.
pub fn get_message_alert(named: Option<XcpNgMessageAlert>, priority: u8) -> XcpNgMessageAlert {
    if let Some(alert) = named {
        return alert;
    }
    if is_alerting_priority(priority) {
        XcpNgMessageAlert::OtherAlarm
    } else {
        XcpNgMessageAlert::None
    }
}

/// Returns `true` for priorities `1..=3`.
pub const fn is_alerting_priority(priority: u8) -> bool {
    priority >= XCP_NG_MOST_SEVERE_PRIORITY && priority <= XCP_NG_ALERTING_PRIORITY_MAX
}

/// Returns `true` for priorities `1..=4`.
pub const fn is_feed_priority(priority: u8) -> bool {
    priority >= XCP_NG_MOST_SEVERE_PRIORITY && priority <= XCP_NG_FEED_PRIORITY_MAX
}

/// Returns `true` if a message stays open until XAPI no longer lists it.
pub const fn is_message_clearable(alert: XcpNgMessageAlert) -> bool {
    !matches!(
        alert,
        XcpNgMessageAlert::None | XcpNgMessageAlert::PoolMasterChanged
    )
}

/// Maps XAPI message priority `1..=5` to OpenTelemetry severity numbers.
pub const fn message_severity_number(priority: u8) -> u8 {
    match priority {
        1 => 21,
        2 => 17,
        3 => 13,
        4 => 10,
        _ => 9,
    }
}

/// Maps XAPI message `cls` strings to [`XcpNgMessageObjectType`].
pub fn object_type_from_class(value: Option<&str>) -> XcpNgMessageObjectType {
    match value.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "vm" => XcpNgMessageObjectType::Vm,
        "host" => XcpNgMessageObjectType::Host,
        "sr" => XcpNgMessageObjectType::StorageRepository,
        "pool" => XcpNgMessageObjectType::Pool,
        "vdi" => XcpNgMessageObjectType::Vdi,
        "" | "unknown" => XcpNgMessageObjectType::Unknown,
        _ => XcpNgMessageObjectType::Other,
    }
}

/// Threshold ALARM variable and value parsed from an XAPI perfmon body (`XcpNgAlarmReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct XcpNgAlarmReading {
    pub variable: String,
    pub value: Option<f64>,
}

const ALARM_VALUE_PREFIX: &str = "value:";
const ALARM_NAME_PREFIX: &str = "<name value=\"";

/// Parses a perfmon ALARM body (`"value: 0.95\nconfig:\n<variable>\n<name value=\"cpu_usage\"/>\n</variable>"`).
pub fn read_alarm_body(body: &str) -> Option<XcpNgAlarmReading> {
    if body.is_empty() {
        return None;
    }

    let text: String = body.chars().take(XO_MAX_MESSAGE_BODY_LENGTH).collect();
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix(ALARM_VALUE_PREFIX)?;
    let first_line = rest.split('\n').next().unwrap_or("");
    let value_text = first_line.trim();
    let parsed_value = if value_text.is_empty() {
        None
    } else {
        value_text.parse::<f64>().ok().filter(|v| v.is_finite())
    };

    let name_start = text.find(ALARM_NAME_PREFIX)?;
    let after_name = text.get(name_start + ALARM_NAME_PREFIX.len()..)?;
    let name_end = after_name.find('"')?;
    if name_end == 0 {
        return None;
    }

    Some(XcpNgAlarmReading {
        variable: after_name[..name_end].trim().to_string(),
        value: parsed_value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alert_and_object_type_wire_roundtrips_and_labels() {
        for alert in [
            XcpNgMessageAlert::VmCrashed,
            XcpNgMessageAlert::HaHostFailed,
            XcpNgMessageAlert::HaStatefileLost,
            XcpNgMessageAlert::HaProtectedVmRestartFailed,
            XcpNgMessageAlert::PbdPlugFailed,
            XcpNgMessageAlert::StorageGcNoSpace,
            XcpNgMessageAlert::PoolMasterChanged,
            XcpNgMessageAlert::OtherAlarm,
            XcpNgMessageAlert::None,
        ] {
            assert_eq!(XcpNgMessageAlert::from_wire(alert.as_str()), alert);
        }
        assert_eq!(
            XcpNgMessageAlert::from_wire("unknown"),
            XcpNgMessageAlert::None
        );

        for (obj, wire, label) in [
            (XcpNgMessageObjectType::Pool, "pool", "Pool"),
            (XcpNgMessageObjectType::Host, "host", "Host"),
            (XcpNgMessageObjectType::Vm, "vm", "VM"),
            (
                XcpNgMessageObjectType::StorageRepository,
                "sr",
                "Storage repository",
            ),
            (XcpNgMessageObjectType::Vdi, "vdi", "Virtual disk"),
            (XcpNgMessageObjectType::Other, "other", "Object"),
            (XcpNgMessageObjectType::Unknown, "unknown", "Object"),
        ] {
            assert_eq!(obj.as_str(), wire);
            assert_eq!(obj.fallback_label(), label);
        }

        assert_eq!(
            object_type_from_class(Some("VM")),
            XcpNgMessageObjectType::Vm
        );
        assert_eq!(
            object_type_from_class(Some("Host")),
            XcpNgMessageObjectType::Host
        );
        assert_eq!(
            object_type_from_class(Some("SR")),
            XcpNgMessageObjectType::StorageRepository
        );
        assert_eq!(
            object_type_from_class(Some("Pool")),
            XcpNgMessageObjectType::Pool
        );
        assert_eq!(
            object_type_from_class(Some("VDI")),
            XcpNgMessageObjectType::Vdi
        );
        assert_eq!(
            object_type_from_class(Some("")),
            XcpNgMessageObjectType::Unknown
        );
        assert_eq!(
            object_type_from_class(None),
            XcpNgMessageObjectType::Unknown
        );
        assert_eq!(
            object_type_from_class(Some("Custom")),
            XcpNgMessageObjectType::Other
        );

        assert_eq!(message_severity_number(1), 21);
        assert_eq!(message_severity_number(2), 17);
        assert_eq!(message_severity_number(3), 13);
        assert_eq!(message_severity_number(4), 10);
        assert_eq!(message_severity_number(5), 9);

        assert!(is_alerting_priority(1));
        assert!(is_alerting_priority(3));
        assert!(!is_alerting_priority(4));
        assert!(is_feed_priority(4));
        assert!(!is_feed_priority(5));
        assert!(is_message_clearable(XcpNgMessageAlert::VmCrashed));
        assert!(!is_message_clearable(XcpNgMessageAlert::None));
        assert!(!is_message_clearable(XcpNgMessageAlert::PoolMasterChanged));
    }

    #[test]
    fn every_xapi_catalog_message_pattern_and_alarm_body_parses() {
        let all_names = [
            "HA_STATEFILE_LOST",
            "HA_HEARTBEAT_APPROACHING_TIMEOUT",
            "HA_STATEFILE_APPROACHING_TIMEOUT",
            "HA_XAPI_HEALTHCHECK_APPROACHING_TIMEOUT",
            "HA_NETWORK_BONDING_ERROR",
            "HA_POOL_OVERCOMMITTED",
            "HA_POOL_DROP_IN_PLAN_EXISTS_FOR",
            "HA_PROTECTED_VM_RESTART_FAILED",
            "HA_HOST_FAILED",
            "HA_HOST_WAS_FENCED",
            "METADATA_LUN_HEALTHY",
            "METADATA_LUN_BROKEN",
            "IP_CONFIGURED_PIF_CAN_UNPLUG",
            "VIF_QOS_FAILED",
            "VBD_QOS_FAILED",
            "VCPU_QOS_FAILED",
            "BOND_STATUS_CHANGED",
            "MULTIPATH_PERIODIC_ALERT",
            "VM_STARTED",
            "VM_SHUTDOWN",
            "VM_REBOOTED",
            "VM_MIGRATED",
            "VM_SNAPSHOTTED",
            "VM_SNAPSHOT_REVERTED",
            "VM_CHECKPOINTED",
            "VM_SUSPENDED",
            "VM_RESUMED",
            "VM_PAUSED",
            "VM_UNPAUSED",
            "VM_CLONED",
            "VM_SECURE_BOOT_FAILED",
            "VM_CRASHED",
            "HOST_SYNC_DATA_FAILED",
            "HOST_CLOCK_SKEW_DETECTED",
            "HOST_CLOCK_WENT_BACKWARDS",
            "POOL_MASTER_TRANSITION",
            "HOST_CPU_FEATURES_DOWN",
            "HOST_CPU_FEATURES_UP",
            "POOL_CPU_FEATURES_DOWN",
            "POOL_CPU_FEATURES_UP",
            "XAPI_STARTUP_BLOCKED_AS_VERSION_HIGHER_THAN_COORDINATOR",
            "FAILED_LOGIN_ATTEMPTS",
            "TLS_VERIFICATION_EMERGENCY_DISABLED",
            "PERIODIC_UPDATE_SYNC_FAILED",
            "PBD_PLUG_FAILED_ON_SERVER_START",
            "SM_GC_NO_SPACE",
            "VDI_CBT_METADATA_INCONSISTENT",
            "VDI_CBT_SNAPSHOT_FAILED",
            "VDI_CBT_RESIZE_FAILED",
            "ALARM",
            "WLB_CONSULTATION_FAILED",
            "WLB_OPTIMIZATION_ALERT",
            "EXTAUTH_INIT_IN_HOST_FAILED",
            "EXTAUTH_IN_POOL_IS_NON_HOMOGENEOUS",
            "LICENSE_DOES_NOT_SUPPORT_POOLING",
            "LICENSE_EXPIRES_SOON",
            "LICENSE_EXPIRED",
            "LICENSE_SERVER_CONNECTED",
            "LICENSE_SERVER_UNAVAILABLE",
            "GRACE_LICENSE",
            "LICENSE_NOT_AVAILABLE",
            "LICENSE_SERVER_UNREACHABLE",
            "LICENSE_SERVER_VERSION_OBSOLETE",
            "PVS_PROXY_NO_CACHE_SR_AVAILABLE",
            "PVS_PROXY_SETUP_FAILED",
            "PVS_PROXY_NO_SERVER_AVAILABLE",
            "PVS_PROXY_SR_OUT_OF_SPACE",
            "VMPP_SNAPSHOT_LOCK_FAILED",
            "VMPP_SNAPSHOT_SUCCEEDED",
            "VMPP_SNAPSHOT_FAILED",
            "VMPP_ARCHIVE_LOCK_FAILED",
            "VMPP_ARCHIVE_FAILED_0",
            "VMPP_ARCHIVE_SUCCEEDED",
            "VMPP_ARCHIVE_TARGET_MOUNT_FAILED",
            "VMPP_ARCHIVE_TARGET_UNMOUNT_FAILED",
            "VMPP_LICENSE_ERROR",
            "VMPP_XAPI_LOGON_FAILURE",
            "VMPP_SNAPSHOT_MISSED_EVENT",
            "VMPP_ARCHIVE_MISSED_EVENT",
            "VMPP_SNAPSHOT_ARCHIVE_ALREADY_EXISTS",
            "VMSS_SNAPSHOT_LOCK_FAILED",
            "VMSS_SNAPSHOT_SUCCEEDED",
            "VMSS_SNAPSHOT_FAILED",
            "VMSS_LICENSE_ERROR",
            "VMSS_XAPI_LOGON_FAILURE",
            "VMSS_SNAPSHOT_MISSED_EVENT",
            "CLUSTER_QUORUM_APPROACHING_LOST",
            "CLUSTER_HOST_ENABLE_FAILED",
            "CLUSTER_HOST_FENCING",
            "CLUSTER_HOST_LEAVING",
            "CLUSTER_HOST_JOINING",
            "HOST_SERVER_CERTIFICATE_EXPIRED",
            "HOST_INTERNAL_CERTIFICATE_EXPIRED",
            "POOL_CA_CERTIFICATE_EXPIRED",
            "POOL_PINNED_CERTIFICATE_EXPIRED",
            "ALL_RUNNING_VMS_IN_ANTI_AFFINITY_GRP_ON_SINGLE_HOST",
        ];
        for name in all_names {
            let def = get_message_definition(name, None);
            assert!((1..=5).contains(&def.priority), "{name}");
            assert!(!def.title.is_empty(), "{name}");
        }

        // Dynamic certificate expiry & kernel error/warning prefixes + unknown names
        for prefix in [
            "HOST_SERVER_CERTIFICATE_EXPIRING_",
            "HOST_INTERNAL_CERTIFICATE_EXPIRING_",
            "POOL_CA_CERTIFICATE_EXPIRING_",
            "POOL_PINNED_CERTIFICATE_EXPIRING_",
        ] {
            assert_eq!(
                get_message_definition(&format!("{prefix}30"), None).priority,
                3
            );
            assert_eq!(
                get_message_definition(&format!("{prefix}14"), None).priority,
                2
            );
            assert_eq!(
                get_message_definition(&format!("{prefix}07"), None).priority,
                1
            );
            assert_eq!(
                get_message_definition(&format!("{prefix}99"), None).object_type,
                XcpNgMessageObjectType::Unknown
            );
        }
        assert_eq!(
            get_message_definition("HOST_KERNEL_ENCOUNTERED_ERROR_OOM", None).priority,
            2
        );
        assert_eq!(
            get_message_definition("HOST_KERNEL_ENCOUNTERED_WARNING_IRQ", None).priority,
            3
        );
        let custom = get_message_definition("CUSTOM_PLUGIN_EVENT", Some(2));
        assert_eq!(custom.title, "Custom plugin event");
        assert_eq!(custom.alert, XcpNgMessageAlert::OtherAlarm);
        assert_eq!(get_message_definition("___", None).title, "XAPI message");
        assert_eq!(normalize_message_priority(Some(0)), None);
        assert_eq!(normalize_message_priority(Some(6)), None);

        // read_alarm_body edge cases
        assert_eq!(read_alarm_body(""), None);
        assert_eq!(read_alarm_body("no value prefix"), None);
        assert_eq!(read_alarm_body("value: 0.95\n<name value=\"\"/>"), None);
        assert_eq!(
            read_alarm_body(
                "value: 0.95\nconfig:\n<variable>\n<name value=\"cpu_usage\"/>\n</variable>"
            ),
            Some(XcpNgAlarmReading {
                variable: "cpu_usage".to_string(),
                value: Some(0.95),
            })
        );
        assert_eq!(
            read_alarm_body("value: \n<name value=\"mem\"/>"),
            Some(XcpNgAlarmReading {
                variable: "mem".to_string(),
                value: None,
            })
        );
        assert_eq!(
            read_alarm_body("value: NaN\n<name value=\"disk\"/>"),
            Some(XcpNgAlarmReading {
                variable: "disk".to_string(),
                value: None,
            })
        );
    }
}
