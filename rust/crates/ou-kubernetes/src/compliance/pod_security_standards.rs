//! The Pod Security Standards, as Kubernetes publishes them (#9627, Node's
//! `PodSecurityStandards`).
//!
//! <https://kubernetes.io/docs/concepts/security/pod-security-standards/> - the Baseline
//! policy's twelve controls and the Restricted policy's six more, each with exactly the
//! fields and allowed values the standard lists, read from what a pod says about itself
//! ([`PodSecurity`]):
//!
//! - Every container counts: containers, initContainers and ephemeralContainers ("If any
//!   of the listed containers fails to meet the requirements, the entire pod will fail
//!   validation").
//! - The standard of the cluster's version ([`KubernetesVersion`]): the safe sysctls grow
//!   with it, Host Probes / Lifecycle Hooks is a control from 1.34, SELinux allows
//!   container_engine_t from 1.31, and the Restricted controls each start at the version
//!   the standard gives them.
//! - Its exemptions: since 1.25 a Windows pod (spec.os.name: windows) is not held to
//!   Privilege Escalation, Seccomp or the Linux capabilities; since 1.36, when user
//!   namespaces became generally available, a Linux pod in its own user namespace
//!   (spec.hostUsers: false) is not held to Running as Non-root or Running as Non-root
//!   user, and under Baseline not to its /proc mount type either.
//!
//! Pod Security Admission's own exemptions - usernames, runtime classes and namespaces in
//! the API server's configuration - are not visible from the API; a namespace is exempted
//! on the Compliance page instead. Pure: the server scores a cluster with it.

use crate::compliance::finding::KubernetesComplianceDetail;
use crate::compliance::version::{is_at_least_minor, KubernetesVersion};
use crate::js_builtins::number_to_string;
use crate::pod_security::{
    jsonb_key_order, PodSecurity, PodSecurityContainer, PodSecurityContainerList,
    APPARMOR_ANNOTATION_PREFIX,
};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

/// `PodSecurityLevel`: the standard's two policies the Compliance page scores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PodSecurityLevel {
    /// "Baseline".
    Baseline,
    /// "Restricted".
    Restricted,
}

impl PodSecurityLevel {
    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "Baseline",
            Self::Restricted => "Restricted",
        }
    }

    /// The level of a name.
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Baseline, Self::Restricted]
            .into_iter()
            .find(|level| level.as_str() == value)
    }
}

/// `PodSecurityControl`: each control by its name in the standard; the names are
/// stable keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PodSecurityControl {
    /// "HostProcess".
    HostProcess,
    /// "Host Namespaces".
    #[serde(rename = "Host Namespaces")]
    HostNamespaces,
    /// "Privileged Containers".
    #[serde(rename = "Privileged Containers")]
    PrivilegedContainers,
    /// "Capabilities".
    Capabilities,
    /// "HostPath Volumes".
    #[serde(rename = "HostPath Volumes")]
    HostPathVolumes,
    /// "Host Ports".
    #[serde(rename = "Host Ports")]
    HostPorts,
    /// "Host Probes / Lifecycle Hooks".
    #[serde(rename = "Host Probes / Lifecycle Hooks")]
    HostProbes,
    /// "AppArmor".
    AppArmor,
    /// "SELinux".
    SELinux,
    /// "/proc Mount Type".
    #[serde(rename = "/proc Mount Type")]
    ProcMount,
    /// "Seccomp".
    Seccomp,
    /// "Sysctls".
    Sysctls,
    /// "Volume Types".
    #[serde(rename = "Volume Types")]
    VolumeTypes,
    /// "Privilege Escalation".
    #[serde(rename = "Privilege Escalation")]
    PrivilegeEscalation,
    /// "Running as Non-root".
    #[serde(rename = "Running as Non-root")]
    RunningAsNonRoot,
    /// "Running as Non-root user".
    #[serde(rename = "Running as Non-root user")]
    RunningAsNonRootUser,
    /// "Seccomp (Restricted)": the Restricted policy's own Seccomp row.
    #[serde(rename = "Seccomp (Restricted)")]
    SeccompRestricted,
    /// "Capabilities (Restricted)": the Restricted policy's own Capabilities row.
    #[serde(rename = "Capabilities (Restricted)")]
    CapabilitiesRestricted,
}

impl PodSecurityControl {
    /// Every control, in the order of Node's enum.
    pub const ALL: [Self; 18] = [
        Self::HostProcess,
        Self::HostNamespaces,
        Self::PrivilegedContainers,
        Self::Capabilities,
        Self::HostPathVolumes,
        Self::HostPorts,
        Self::HostProbes,
        Self::AppArmor,
        Self::SELinux,
        Self::ProcMount,
        Self::Seccomp,
        Self::Sysctls,
        Self::VolumeTypes,
        Self::PrivilegeEscalation,
        Self::RunningAsNonRoot,
        Self::RunningAsNonRootUser,
        Self::SeccompRestricted,
        Self::CapabilitiesRestricted,
    ];

    /// Its name in the standard, as Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HostProcess => "HostProcess",
            Self::HostNamespaces => "Host Namespaces",
            Self::PrivilegedContainers => "Privileged Containers",
            Self::Capabilities => "Capabilities",
            Self::HostPathVolumes => "HostPath Volumes",
            Self::HostPorts => "Host Ports",
            Self::HostProbes => "Host Probes / Lifecycle Hooks",
            Self::AppArmor => "AppArmor",
            Self::SELinux => "SELinux",
            Self::ProcMount => "/proc Mount Type",
            Self::Seccomp => "Seccomp",
            Self::Sysctls => "Sysctls",
            Self::VolumeTypes => "Volume Types",
            Self::PrivilegeEscalation => "Privilege Escalation",
            Self::RunningAsNonRoot => "Running as Non-root",
            Self::RunningAsNonRootUser => "Running as Non-root user",
            Self::SeccompRestricted => "Seccomp (Restricted)",
            Self::CapabilitiesRestricted => "Capabilities (Restricted)",
        }
    }

    /// The control of a name (a requirement the scoring reads as one).
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|control| control.as_str() == value)
    }
}

/// `BASELINE_CONTROLS`: the Baseline policy's controls, in the standard's order.
pub const BASELINE_CONTROLS: [PodSecurityControl; 12] = [
    PodSecurityControl::HostProcess,
    PodSecurityControl::HostNamespaces,
    PodSecurityControl::PrivilegedContainers,
    PodSecurityControl::Capabilities,
    PodSecurityControl::HostPathVolumes,
    PodSecurityControl::HostPorts,
    PodSecurityControl::HostProbes,
    PodSecurityControl::AppArmor,
    PodSecurityControl::SELinux,
    PodSecurityControl::ProcMount,
    PodSecurityControl::Seccomp,
    PodSecurityControl::Sysctls,
];

/// `RESTRICTED_ONLY_CONTROLS`: what the Restricted policy adds to "Everything from the
/// Baseline policy".
pub const RESTRICTED_ONLY_CONTROLS: [PodSecurityControl; 6] = [
    PodSecurityControl::VolumeTypes,
    PodSecurityControl::PrivilegeEscalation,
    PodSecurityControl::RunningAsNonRoot,
    PodSecurityControl::RunningAsNonRootUser,
    PodSecurityControl::SeccompRestricted,
    PodSecurityControl::CapabilitiesRestricted,
];

/// `POD_SECURITY_CONTROL_SINCE`: the minor version a control joined the standard in,
/// where it was not in 1.0.
pub const POD_SECURITY_CONTROL_SINCE: [(PodSecurityControl, u32); 5] = [
    (PodSecurityControl::HostProbes, 34),
    (PodSecurityControl::PrivilegeEscalation, 8),
    (PodSecurityControl::SeccompRestricted, 19),
    (PodSecurityControl::CapabilitiesRestricted, 22),
    (PodSecurityControl::RunningAsNonRootUser, 23),
];

/// `POD_SECURITY_CONTROL_SINCE[control]`: the minor version the control joined the
/// standard in, `None` for one that was in 1.0.
pub fn pod_security_control_since(control: PodSecurityControl) -> Option<u32> {
    POD_SECURITY_CONTROL_SINCE
        .iter()
        .find(|(each, _)| *each == control)
        .map(|(_, since)| *since)
}

/// `BASELINE_ALLOWED_CAPABILITIES`: the capabilities Baseline lets a container add.
pub const BASELINE_ALLOWED_CAPABILITIES: &[&str] = &[
    "AUDIT_WRITE",
    "CHOWN",
    "DAC_OVERRIDE",
    "FOWNER",
    "FSETID",
    "KILL",
    "MKNOD",
    "NET_BIND_SERVICE",
    "SETFCAP",
    "SETGID",
    "SETPCAP",
    "SETUID",
    "SYS_CHROOT",
];

/// `RESTRICTED_ALLOWED_CAPABILITY`: the one capability Restricted lets a container add
/// back after dropping ALL.
pub const RESTRICTED_ALLOWED_CAPABILITY: &str = "NET_BIND_SERVICE";

/// `RESTRICTED_ALLOWED_VOLUME_TYPES`: the volume sources Restricted permits.
pub const RESTRICTED_ALLOWED_VOLUME_TYPES: &[&str] = &[
    "configMap",
    "csi",
    "downwardAPI",
    "emptyDir",
    "ephemeral",
    "persistentVolumeClaim",
    "projected",
    "secret",
];

/// An entry of `ALLOWED_SELINUX_TYPES`: `{ type, since }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AllowedSeLinuxType {
    /// `type`.
    #[serde(rename = "type")]
    pub se_linux_type: &'static str,
    /// `since`: the minor version it was allowed from.
    pub since: u32,
}

/// `ALLOWED_SELINUX_TYPES`: the SELinux types Baseline permits, and the minor version
/// each was allowed from.
pub const ALLOWED_SELINUX_TYPES: [AllowedSeLinuxType; 4] = [
    AllowedSeLinuxType {
        se_linux_type: "container_t",
        since: 0,
    },
    AllowedSeLinuxType {
        se_linux_type: "container_init_t",
        since: 0,
    },
    AllowedSeLinuxType {
        se_linux_type: "container_kvm_t",
        since: 0,
    },
    AllowedSeLinuxType {
        se_linux_type: "container_engine_t",
        since: 31,
    },
];

/// An entry of `SAFE_SYSCTLS`: `{ name, since }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SafeSysctl {
    /// `name`.
    pub name: &'static str,
    /// `since`: the minor version it joined the safe list in.
    pub since: u32,
}

const fn safe_sysctl(name: &'static str, since: u32) -> SafeSysctl {
    SafeSysctl { name, since }
}

/// `SAFE_SYSCTLS`: the safe sysctls, and the minor version each joined the list in.
pub const SAFE_SYSCTLS: [SafeSysctl; 14] = [
    safe_sysctl("kernel.shm_rmid_forced", 0),
    safe_sysctl("net.ipv4.ip_local_port_range", 0),
    safe_sysctl("net.ipv4.ip_unprivileged_port_start", 0),
    safe_sysctl("net.ipv4.tcp_syncookies", 0),
    safe_sysctl("net.ipv4.ping_group_range", 0),
    safe_sysctl("net.ipv4.ip_local_reserved_ports", 27),
    safe_sysctl("net.ipv4.tcp_keepalive_time", 29),
    safe_sysctl("net.ipv4.tcp_fin_timeout", 29),
    safe_sysctl("net.ipv4.tcp_keepalive_intvl", 29),
    safe_sysctl("net.ipv4.tcp_keepalive_probes", 29),
    safe_sysctl("net.ipv4.tcp_rmem", 32),
    safe_sysctl("net.ipv4.tcp_wmem", 32),
    safe_sysctl("net.ipv4.tcp_slow_start_after_idle", 37),
    safe_sysctl("net.ipv4.tcp_notsent_lowat", 37),
];

/// The profile types the AppArmor, Seccomp and Seccomp (Restricted) controls allow.
const RUNTIME_DEFAULT: &str = "RuntimeDefault";
const LOCALHOST: &str = "Localhost";
const ALLOWED_PROFILE_TYPES: [&str; 2] = [RUNTIME_DEFAULT, LOCALHOST];

fn is_allowed_profile_type(value: &str) -> bool {
    ALLOWED_PROFILE_TYPES.contains(&value)
}

/// Since Kubernetes 1.25 a Windows pod is held to fewer Linux-only controls.
const WINDOWS_RELAXED_SINCE: u32 = 25;

/// Since Kubernetes 1.36 a pod in its own user namespace is held to fewer controls.
const USER_NAMESPACE_RELAXED_SINCE: u32 = 36;

fn is_at_least(version: &KubernetesVersion, since: u32) -> bool {
    is_at_least_minor(version, f64::from(since))
}

/// `PodSecurityOptions`: the level a pod is held to, and the standard's version.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PodSecurityOptions {
    /// `level`.
    pub level: PodSecurityLevel,
    /// `version`.
    pub version: KubernetesVersion,
}

/// `getPodSecurityControls`: the controls of a level, as the standard of this version
/// has them.
pub fn get_pod_security_controls(
    level: PodSecurityLevel,
    version: &KubernetesVersion,
) -> Vec<PodSecurityControl> {
    // Baseline's, or `[...BASELINE_CONTROLS, ...RESTRICTED_ONLY_CONTROLS]`.
    let restricted_only: &[PodSecurityControl] = match level {
        PodSecurityLevel::Baseline => &[],
        PodSecurityLevel::Restricted => &RESTRICTED_ONLY_CONTROLS,
    };
    BASELINE_CONTROLS
        .iter()
        .chain(restricted_only)
        .copied()
        .filter(|control| {
            pod_security_control_since(*control).is_none_or(|since| is_at_least(version, since))
        })
        .collect()
}

/// `isSafeSysctl`.
pub fn is_safe_sysctl(name: &str, version: &KubernetesVersion) -> bool {
    SAFE_SYSCTLS
        .iter()
        .any(|sysctl| sysctl.name == name && is_at_least(version, sysctl.since))
}

/// `isAllowedSELinuxType`.
pub fn is_allowed_se_linux_type(se_linux_type: &str, version: &KubernetesVersion) -> bool {
    ALLOWED_SELINUX_TYPES.iter().any(|allowed| {
        allowed.se_linux_type == se_linux_type && is_at_least(version, allowed.since)
    })
}

/// `isWindowsPodRelaxed`: a Windows pod, which the Linux-only controls do not apply to
/// (1.25+).
pub fn is_windows_pod_relaxed(pod: &PodSecurity, version: &KubernetesVersion) -> bool {
    pod.os_name.as_deref() == Some("windows") && is_at_least(version, WINDOWS_RELAXED_SINCE)
}

/// `isInOwnUserNamespace`: a Linux pod in its own user namespace, whose root is no root
/// on the host (1.36+).
pub fn is_in_own_user_namespace(pod: &PodSecurity, version: &KubernetesVersion) -> bool {
    pod.host_users == Some(false)
        && pod.os_name.as_deref() != Some("windows")
        && is_at_least(version, USER_NAMESPACE_RELAXED_SINCE)
}

/// `containersIn`: the pod's containers, of the lists given (of every list without).
fn containers_in<'a>(
    pod: &'a PodSecurity,
    lists: Option<&'a [PodSecurityContainerList]>,
) -> impl Iterator<Item = &'a PodSecurityContainer> + 'a {
    pod.containers
        .iter()
        .filter(move |container| lists.is_none_or(|lists| lists.contains(&container.list)))
}

/// `isSetTo`: a field the standard allows only some values of, set to one.
fn is_set_to(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

/// A detail of the pod's own field, set to a value.
fn pod_value(field: &str, value: &str) -> KubernetesComplianceDetail {
    KubernetesComplianceDetail {
        field: field.to_string(),
        value: Some(value.to_string()),
        ..KubernetesComplianceDetail::default()
    }
}

/// A detail of a container's field, set to a value.
fn container_value(container: &str, field: &str, value: &str) -> KubernetesComplianceDetail {
    KubernetesComplianceDetail {
        container: Some(container.to_string()),
        field: field.to_string(),
        value: Some(value.to_string()),
        ..KubernetesComplianceDetail::default()
    }
}

/// A detail of a container's field that is not set.
fn container_not_set(container: &str, field: &str) -> KubernetesComplianceDetail {
    KubernetesComplianceDetail {
        container: Some(container.to_string()),
        field: field.to_string(),
        is_not_set: Some(true),
        ..KubernetesComplianceDetail::default()
    }
}

// ---------------------------------------------------------------------------
// The Baseline controls
// ---------------------------------------------------------------------------

const HOST_PROCESS_FIELD: &str = "securityContext.windowsOptions.hostProcess";

fn check_host_process(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    let mut details = Vec::new();
    if pod.windows_host_process == Some(true) {
        details.push(pod_value(HOST_PROCESS_FIELD, "true"));
    }
    for container in containers_in(pod, None) {
        if container.windows_host_process == Some(true) {
            details.push(container_value(&container.name, HOST_PROCESS_FIELD, "true"));
        }
    }
    details
}

fn check_host_namespaces(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    [
        ("hostNetwork", pod.host_network),
        ("hostPID", pod.host_pid),
        ("hostIPC", pod.host_ipc),
    ]
    .into_iter()
    .filter(|(_, value)| *value == Some(true))
    .map(|(field, _)| pod_value(field, "true"))
    .collect()
}

fn check_privileged(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    containers_in(pod, None)
        .filter(|container| container.privileged == Some(true))
        .map(|container| container_value(&container.name, "securityContext.privileged", "true"))
        .collect()
}

fn check_baseline_capabilities(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    let mut details = Vec::new();
    for container in containers_in(pod, None) {
        let added: Vec<&str> = container
            .capabilities_add
            .iter()
            .flatten()
            .map(String::as_str)
            .filter(|capability| !BASELINE_ALLOWED_CAPABILITIES.contains(capability))
            .collect();
        if !added.is_empty() {
            details.push(container_value(
                &container.name,
                CAPABILITIES_ADD_FIELD,
                &added.join(", "),
            ));
        }
    }
    details
}

fn check_host_path_volumes(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    pod.volumes
        .iter()
        .filter(|volume| volume.volume_type == "hostPath")
        .map(|volume| KubernetesComplianceDetail {
            volume: Some(volume.name.clone()),
            field: "hostPath".to_string(),
            // `volume.hostPath || undefined`: an empty path is none.
            value: volume.host_path.clone().filter(|path| !path.is_empty()),
            ..KubernetesComplianceDetail::default()
        })
        .collect()
}

/// A whole number the block holds as the JavaScript number Node read: exact, as the
/// foundation read it from one.
fn js_number(value: i64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let number = value as f64;
    number
}

fn check_host_ports(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    containers_in(pod, None)
        .filter(|container| {
            container
                .host_ports
                .as_ref()
                .is_some_and(|ports| !ports.is_empty())
        })
        .map(|container| {
            // `hostPorts.join(", ")`: each as `String(number)` writes it.
            let ports: Vec<String> = container
                .host_ports
                .iter()
                .flatten()
                .map(|port| number_to_string(js_number(*port)))
                .collect();
            container_value(&container.name, "ports[*].hostPort", &ports.join(", "))
        })
        .collect()
}

/// The lists Host Probes reads: the standard lists containers and initContainers, and
/// ephemeral containers have no probes.
const PROBED_LISTS: [PodSecurityContainerList; 2] = [
    PodSecurityContainerList::Containers,
    PodSecurityContainerList::InitContainers,
];

fn check_host_probes(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    let mut details = Vec::new();
    for container in containers_in(pod, Some(&PROBED_LISTS)) {
        for probe in container.probe_hosts.iter().flatten() {
            details.push(container_value(&container.name, &probe.field, &probe.host));
        }
    }
    details
}

const APPARMOR_FIELD: &str = "securityContext.appArmorProfile.type";

/// A key JavaScript lists before the others: an array index, the canonical decimal of a
/// whole number below 2^32 - 1.
fn array_index(key: &str) -> Option<u64> {
    let canonical = key == "0" || (!key.starts_with('0') && !key.is_empty());
    if !canonical || key.len() > 10 || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    key.parse::<u64>()
        .ok()
        .filter(|index| *index < 4_294_967_295)
}

/// The order `Object.entries` gave a stored object's keys: Node read the object from
/// Postgres' jsonb, whose order ([`jsonb_key_order`]) its keys were made in, and
/// JavaScript lists the keys that are array indices first, by their number.
fn stored_entries_order(a: &str, b: &str) -> Ordering {
    match (array_index(a), array_index(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => jsonb_key_order(a, b),
    }
}

fn check_app_armor(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    let mut details = Vec::new();
    if let Some(profile) = is_set_to(pod.app_armor_profile_type.as_deref()) {
        if !is_allowed_profile_type(profile) {
            details.push(pod_value(APPARMOR_FIELD, profile));
        }
    }
    for container in containers_in(pod, None) {
        if let Some(profile) = is_set_to(container.app_armor_profile_type.as_deref()) {
            if !is_allowed_profile_type(profile) {
                details.push(container_value(&container.name, APPARMOR_FIELD, profile));
            }
        }
    }

    // The annotation before the field: runtime/default or localhost/<profile>.
    let mut annotations: Vec<(&String, &String)> =
        pod.app_armor_annotations.iter().flatten().collect();
    annotations.sort_by(|(a, _), (b, _)| stored_entries_order(a, b));
    for (container, profile) in annotations {
        if !profile.is_empty() && profile != "runtime/default" && !profile.starts_with("localhost/")
        {
            details.push(pod_value(
                &format!("metadata.annotations[\"{APPARMOR_ANNOTATION_PREFIX}{container}\"]"),
                profile,
            ));
        }
    }
    details
}

/// `seLinuxDetails`: what the SELinux options of the pod or of one container fail by.
fn se_linux_details(
    se_linux_type: Option<&str>,
    se_linux_user: Option<&str>,
    se_linux_role: Option<&str>,
    version: &KubernetesVersion,
    container: Option<&str>,
) -> Vec<KubernetesComplianceDetail> {
    let detail = |field: &str, value: &str| KubernetesComplianceDetail {
        container: container.map(str::to_string),
        field: field.to_string(),
        value: Some(value.to_string()),
        ..KubernetesComplianceDetail::default()
    };
    let mut details = Vec::new();
    if let Some(value) = is_set_to(se_linux_type) {
        if !is_allowed_se_linux_type(value, version) {
            details.push(detail("securityContext.seLinuxOptions.type", value));
        }
    }
    if let Some(value) = is_set_to(se_linux_user) {
        details.push(detail("securityContext.seLinuxOptions.user", value));
    }
    if let Some(value) = is_set_to(se_linux_role) {
        details.push(detail("securityContext.seLinuxOptions.role", value));
    }
    details
}

fn check_se_linux(
    pod: &PodSecurity,
    version: &KubernetesVersion,
) -> Vec<KubernetesComplianceDetail> {
    let mut details = se_linux_details(
        pod.se_linux_type.as_deref(),
        pod.se_linux_user.as_deref(),
        pod.se_linux_role.as_deref(),
        version,
        None,
    );
    for container in containers_in(pod, None) {
        details.extend(se_linux_details(
            container.se_linux_type.as_deref(),
            container.se_linux_user.as_deref(),
            container.se_linux_role.as_deref(),
            version,
            Some(&container.name),
        ));
    }
    details
}

fn check_proc_mount(
    pod: &PodSecurity,
    options: &PodSecurityOptions,
) -> Vec<KubernetesComplianceDetail> {
    // Under Baseline, a pod in its own user namespace may unmask /proc (1.36+).
    if options.level == PodSecurityLevel::Baseline
        && is_in_own_user_namespace(pod, &options.version)
    {
        return Vec::new();
    }
    containers_in(pod, None)
        .filter_map(|container| {
            is_set_to(container.proc_mount.as_deref())
                .filter(|proc_mount| *proc_mount != "Default")
                .map(|proc_mount| {
                    container_value(&container.name, "securityContext.procMount", proc_mount)
                })
        })
        .collect()
}

const SECCOMP_FIELD: &str = "securityContext.seccompProfile.type";

fn check_baseline_seccomp(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    let mut details = Vec::new();
    if let Some(profile) = is_set_to(pod.seccomp_profile_type.as_deref()) {
        if !is_allowed_profile_type(profile) {
            details.push(pod_value(SECCOMP_FIELD, profile));
        }
    }
    for container in containers_in(pod, None) {
        if let Some(profile) = is_set_to(container.seccomp_profile_type.as_deref()) {
            if !is_allowed_profile_type(profile) {
                details.push(container_value(&container.name, SECCOMP_FIELD, profile));
            }
        }
    }
    details
}

fn check_sysctls(
    pod: &PodSecurity,
    version: &KubernetesVersion,
) -> Vec<KubernetesComplianceDetail> {
    let unsafe_sysctls: Vec<&str> = pod
        .sysctls
        .iter()
        .flatten()
        .map(String::as_str)
        .filter(|name| !is_safe_sysctl(name, version))
        .collect();
    if unsafe_sysctls.is_empty() {
        Vec::new()
    } else {
        vec![pod_value(
            "securityContext.sysctls",
            &unsafe_sysctls.join(", "),
        )]
    }
}

// ---------------------------------------------------------------------------
// The Restricted controls
// ---------------------------------------------------------------------------

fn check_volume_types(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    pod.volumes
        .iter()
        .filter(|volume| !RESTRICTED_ALLOWED_VOLUME_TYPES.contains(&volume.volume_type.as_str()))
        .map(|volume| KubernetesComplianceDetail {
            volume: Some(volume.name.clone()),
            field: if volume.volume_type.is_empty() {
                "volumes[*]".to_string()
            } else {
                volume.volume_type.clone()
            },
            ..KubernetesComplianceDetail::default()
        })
        .collect()
}

const ALLOW_PRIVILEGE_ESCALATION_FIELD: &str = "securityContext.allowPrivilegeEscalation";

fn check_privilege_escalation(
    pod: &PodSecurity,
    version: &KubernetesVersion,
) -> Vec<KubernetesComplianceDetail> {
    if is_windows_pod_relaxed(pod, version) {
        return Vec::new();
    }
    containers_in(pod, None)
        .filter(|container| container.allow_privilege_escalation != Some(false))
        .map(|container| {
            if container.allow_privilege_escalation == Some(true) {
                container_value(&container.name, ALLOW_PRIVILEGE_ESCALATION_FIELD, "true")
            } else {
                container_not_set(&container.name, ALLOW_PRIVILEGE_ESCALATION_FIELD)
            }
        })
        .collect()
}

const RUN_AS_NON_ROOT_FIELD: &str = "securityContext.runAsNonRoot";

fn check_running_as_non_root(
    pod: &PodSecurity,
    version: &KubernetesVersion,
) -> Vec<KubernetesComplianceDetail> {
    if is_in_own_user_namespace(pod, version) {
        return Vec::new();
    }
    let mut details = Vec::new();
    if pod.run_as_non_root == Some(false) {
        details.push(pod_value(RUN_AS_NON_ROOT_FIELD, "false"));
    }
    for container in containers_in(pod, None) {
        match container.run_as_non_root {
            Some(false) => {
                details.push(container_value(
                    &container.name,
                    RUN_AS_NON_ROOT_FIELD,
                    "false",
                ));
            }
            // A container may leave it unset only when the pod sets it to true.
            None if pod.run_as_non_root != Some(true) => {
                details.push(container_not_set(&container.name, RUN_AS_NON_ROOT_FIELD));
            }
            _ => {}
        }
    }
    details
}

const RUN_AS_USER_FIELD: &str = "securityContext.runAsUser";

fn check_running_as_non_root_user(
    pod: &PodSecurity,
    version: &KubernetesVersion,
) -> Vec<KubernetesComplianceDetail> {
    if is_in_own_user_namespace(pod, version) {
        return Vec::new();
    }
    let mut details = Vec::new();
    if pod.run_as_user == Some(0) {
        details.push(pod_value(RUN_AS_USER_FIELD, "0"));
    }
    for container in containers_in(pod, None) {
        if container.run_as_user == Some(0) {
            details.push(container_value(&container.name, RUN_AS_USER_FIELD, "0"));
        }
    }
    details
}

/// `getSeccompRestrictedDetails`: Restricted's Seccomp - every container's profile set
/// to RuntimeDefault or Localhost, on the container or on the pod for the containers
/// that leave it unset; Unconfined anywhere fails.
pub fn get_seccomp_restricted_details(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    let mut details = Vec::new();
    let is_pod_set = is_allowed_profile_type(pod.seccomp_profile_type.as_deref().unwrap_or(""));
    if let Some(profile) = is_set_to(pod.seccomp_profile_type.as_deref()) {
        if !is_pod_set {
            details.push(pod_value(SECCOMP_FIELD, profile));
        }
    }
    for container in containers_in(pod, None) {
        match is_set_to(container.seccomp_profile_type.as_deref()) {
            Some(profile) => {
                if !is_allowed_profile_type(profile) {
                    details.push(container_value(&container.name, SECCOMP_FIELD, profile));
                }
            }
            None if !is_pod_set => {
                details.push(container_not_set(&container.name, SECCOMP_FIELD));
            }
            None => {}
        }
    }
    details
}

fn check_restricted_seccomp(
    pod: &PodSecurity,
    version: &KubernetesVersion,
) -> Vec<KubernetesComplianceDetail> {
    if is_windows_pod_relaxed(pod, version) {
        Vec::new()
    } else {
        get_seccomp_restricted_details(pod)
    }
}

const CAPABILITIES_DROP_FIELD: &str = "securityContext.capabilities.drop";
const CAPABILITIES_ADD_FIELD: &str = "securityContext.capabilities.add";

fn check_restricted_capabilities(
    pod: &PodSecurity,
    version: &KubernetesVersion,
) -> Vec<KubernetesComplianceDetail> {
    if is_windows_pod_relaxed(pod, version) {
        return Vec::new();
    }
    let mut details = Vec::new();
    for container in containers_in(pod, None) {
        let dropped: &[String] = container.capabilities_drop.as_deref().unwrap_or(&[]);
        if !dropped.iter().any(|capability| capability == "ALL") {
            details.push(if dropped.is_empty() {
                container_not_set(&container.name, CAPABILITIES_DROP_FIELD)
            } else {
                container_value(
                    &container.name,
                    CAPABILITIES_DROP_FIELD,
                    &dropped.join(", "),
                )
            });
        }
        let added: Vec<&str> = container
            .capabilities_add
            .iter()
            .flatten()
            .map(String::as_str)
            .filter(|capability| *capability != RESTRICTED_ALLOWED_CAPABILITY)
            .collect();
        if !added.is_empty() {
            details.push(container_value(
                &container.name,
                CAPABILITIES_ADD_FIELD,
                &added.join(", "),
            ));
        }
    }
    details
}

// ---------------------------------------------------------------------------
// A pod against a control, and a pod against a level
// ---------------------------------------------------------------------------

/// `checkPodSecurityControl`: what a pod fails one control by - nothing when it meets
/// it, when the control is not part of the level at that version, or when the pod is
/// exempt from it.
pub fn check_pod_security_control(
    control: PodSecurityControl,
    pod: &PodSecurity,
    options: &PodSecurityOptions,
) -> Vec<KubernetesComplianceDetail> {
    if !get_pod_security_controls(options.level, &options.version).contains(&control) {
        return Vec::new();
    }
    let version = &options.version;
    match control {
        PodSecurityControl::HostProcess => check_host_process(pod),
        PodSecurityControl::HostNamespaces => check_host_namespaces(pod),
        PodSecurityControl::PrivilegedContainers => check_privileged(pod),
        PodSecurityControl::Capabilities => check_baseline_capabilities(pod),
        PodSecurityControl::HostPathVolumes => check_host_path_volumes(pod),
        PodSecurityControl::HostPorts => check_host_ports(pod),
        PodSecurityControl::HostProbes => check_host_probes(pod),
        PodSecurityControl::AppArmor => check_app_armor(pod),
        PodSecurityControl::SELinux => check_se_linux(pod, version),
        PodSecurityControl::ProcMount => check_proc_mount(pod, options),
        PodSecurityControl::Seccomp => check_baseline_seccomp(pod),
        PodSecurityControl::Sysctls => check_sysctls(pod, version),
        PodSecurityControl::VolumeTypes => check_volume_types(pod),
        PodSecurityControl::PrivilegeEscalation => check_privilege_escalation(pod, version),
        PodSecurityControl::RunningAsNonRoot => check_running_as_non_root(pod, version),
        PodSecurityControl::RunningAsNonRootUser => check_running_as_non_root_user(pod, version),
        PodSecurityControl::SeccompRestricted => check_restricted_seccomp(pod, version),
        PodSecurityControl::CapabilitiesRestricted => check_restricted_capabilities(pod, version),
    }
}

/// `PodSecurityViolation`: a control a pod fails, and by what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodSecurityViolation {
    /// `control`.
    pub control: PodSecurityControl,
    /// `details`.
    pub details: Vec<KubernetesComplianceDetail>,
}

/// `evaluatePodSecurity`: every control of the level the pod fails, in the standard's
/// order.
pub fn evaluate_pod_security(
    pod: &PodSecurity,
    options: &PodSecurityOptions,
) -> Vec<PodSecurityViolation> {
    get_pod_security_controls(options.level, &options.version)
        .into_iter()
        .filter_map(|control| {
            let details = check_pod_security_control(control, pod, options);
            (!details.is_empty()).then_some(PodSecurityViolation { control, details })
        })
        .collect()
}

/// `meetsPodSecurityLevel`.
pub fn meets_pod_security_level(pod: &PodSecurity, options: &PodSecurityOptions) -> bool {
    evaluate_pod_security(pod, options).is_empty()
}

#[cfg(test)]
mod tests;
