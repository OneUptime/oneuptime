//! What a pod says about its own security (#9627, Node's `KubernetesPodSecurity`):
//! one small block on a pod's stored spec (`spec.security`) holding exactly what the
//! Pod Security Standards and the CIS Kubernetes Benchmark read, with the names
//! Kubernetes gives them. A field the pod does not set is left out.

use crate::js::number_value;
use crate::plain::Plain;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// `POD_SECURITY_BLOCK_VERSION`: raised when the block changes shape.
pub const POD_SECURITY_BLOCK_VERSION: i64 = 1;

/// The most entries of one list a block keeps.
const MAX_LIST_LENGTH: usize = 100;

/// Maximum UTF-8 byte length kept for an AppArmor annotation container name.
const MAX_APPARMOR_KEY_BYTES: usize = 253;

/// Maximum UTF-8 byte length kept for an AppArmor annotation profile value.
const MAX_APPARMOR_VALUE_BYTES: usize = 512;

/// The three lists a pod's containers are in, as Kubernetes names them.
pub const POD_SECURITY_CONTAINER_LISTS: [&str; 3] =
    ["containers", "initContainers", "ephemeralContainers"];

/// `APPARMOR_ANNOTATION_PREFIX`.
pub const APPARMOR_ANNOTATION_PREFIX: &str = "container.apparmor.security.beta.kubernetes.io/";

/// The probes and hooks whose host the standards read, as fields of a container.
const PROBE_HOST_FIELDS: [&[&str]; 10] = [
    &["livenessProbe", "httpGet"],
    &["livenessProbe", "tcpSocket"],
    &["readinessProbe", "httpGet"],
    &["readinessProbe", "tcpSocket"],
    &["startupProbe", "httpGet"],
    &["startupProbe", "tcpSocket"],
    &["lifecycle", "postStart", "httpGet"],
    &["lifecycle", "postStart", "tcpSocket"],
    &["lifecycle", "preStop", "httpGet"],
    &["lifecycle", "preStop", "tcpSocket"],
];

/// `asObject`: the value when it is an object, else an empty one.
fn as_object(value: &Plain) -> &Plain {
    static EMPTY: Plain = Plain::Map(Vec::new());
    if value.is_map() {
        value
    } else {
        &EMPTY
    }
}

/// `readBoolean`: true or false, or the strings of them.
fn read_boolean(value: &Plain) -> Option<bool> {
    match value {
        Plain::Bool(flag) => Some(*flag),
        Plain::Text(text) if text == "true" => Some(true),
        Plain::Text(text) if text == "false" => Some(false),
        _ => None,
    }
}

/// `readInteger`: a whole number, or its digits.
fn read_integer(value: &Plain) -> Option<f64> {
    match value {
        Plain::Number(number) if number.is_finite() && number.fract() == 0.0 => Some(*number),
        Plain::Text(text) => {
            let trimmed = text.trim();
            let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let parsed = trimmed.parse::<f64>().ok()?;
            (parsed.abs() <= 9_007_199_254_740_991.0).then_some(parsed)
        }
        _ => None,
    }
}

fn read_text(value: &Plain) -> Option<String> {
    value.as_text().map(str::to_string)
}

fn read_text_list(value: &Plain) -> Option<Vec<String>> {
    let items: Vec<String> = value
        .items()
        .iter()
        .filter_map(Plain::as_text)
        .take(MAX_LIST_LENGTH)
        .map(str::to_string)
        .collect();
    (!items.is_empty()).then_some(items)
}

/// An object holding only the fields that are set (`withoutUnset`).
#[derive(Default)]
struct Block(Map<String, Value>);

impl Block {
    fn text(&mut self, key: &str, value: Option<String>) {
        if let Some(value) = value {
            self.0.insert(key.to_string(), Value::String(value));
        }
    }
    fn flag(&mut self, key: &str, value: Option<bool>) {
        if let Some(value) = value {
            self.0.insert(key.to_string(), Value::Bool(value));
        }
    }
    fn number(&mut self, key: &str, value: Option<f64>) {
        if let Some(value) = value {
            self.0.insert(key.to_string(), number_value(value));
        }
    }
    fn value(&mut self, key: &str, value: Option<Value>) {
        if let Some(value) = value {
            self.0.insert(key.to_string(), value);
        }
    }
    fn texts(&mut self, key: &str, value: Option<Vec<String>>) {
        self.value(
            key,
            value.map(|items| Value::Array(items.into_iter().map(Value::String).collect())),
        );
    }
}

/// What a securityContext says, the pod's or a container's, by the block's names.
fn add_security_context_fields(block: &mut Block, context: &Plain, with_windows: bool) {
    let se_linux = as_object(context.get("seLinuxOptions"));
    block.flag("runAsNonRoot", read_boolean(context.get("runAsNonRoot")));
    block.number("runAsUser", read_integer(context.get("runAsUser")));
    block.text(
        "seccompProfileType",
        read_text(as_object(context.get("seccompProfile")).get("type")),
    );
    block.text(
        "appArmorProfileType",
        read_text(as_object(context.get("appArmorProfile")).get("type")),
    );
    block.text("seLinuxType", read_text(se_linux.get("type")));
    block.text("seLinuxUser", read_text(se_linux.get("user")));
    block.text("seLinuxRole", read_text(se_linux.get("role")));
    if with_windows {
        block.flag(
            "windowsHostProcess",
            read_boolean(as_object(context.get("windowsOptions")).get("hostProcess")),
        );
    }
}

fn read_probe_hosts(container: &Plain) -> Vec<Value> {
    let mut hosts = Vec::new();
    for path in PROBE_HOST_FIELDS {
        let mut node = container;
        for key in path {
            node = as_object(node.get(key));
        }
        if let Some(host) = read_text(node.get("host")).filter(|host| !host.is_empty()) {
            let mut entry = Map::new();
            entry.insert(
                "field".into(),
                Value::String(format!("{}.host", path.join("."))),
            );
            entry.insert("host".into(), Value::String(host));
            hosts.push(Value::Object(entry));
        }
    }
    hosts
}

fn read_container(value: &Plain, list: &str) -> Option<Value> {
    let container = as_object(value);
    let name = read_text(container.get("name")).filter(|name| !name.is_empty())?;
    let context = as_object(container.get("securityContext"));
    let capabilities = as_object(context.get("capabilities"));
    let host_ports: Vec<Value> = container
        .get("ports")
        .items()
        .iter()
        .filter_map(|port| read_integer(as_object(port).get("hostPort")))
        .filter(|port| *port != 0.0)
        .take(MAX_LIST_LENGTH)
        .map(number_value)
        .collect();
    let mut secret_env = Vec::new();
    for variable in container.get("env").items() {
        let entry = as_object(variable);
        let secret_ref = as_object(as_object(entry.get("valueFrom")).get("secretKeyRef"));
        let secret = read_text(secret_ref.get("name")).filter(|s| !s.is_empty());
        let variable_name = read_text(entry.get("name")).filter(|s| !s.is_empty());
        if let (Some(secret), Some(variable_name)) = (secret, variable_name) {
            if secret_env.len() < MAX_LIST_LENGTH {
                let mut item = Map::new();
                item.insert("variable".into(), Value::String(variable_name));
                item.insert("secret".into(), Value::String(secret));
                secret_env.push(Value::Object(item));
            }
        }
    }
    let secret_env_from: Vec<String> = container
        .get("envFrom")
        .items()
        .iter()
        .filter_map(|source| read_text(as_object(as_object(source).get("secretRef")).get("name")))
        .filter(|secret| !secret.is_empty())
        .take(MAX_LIST_LENGTH)
        .collect();
    let probe_hosts = read_probe_hosts(container);
    let mut limits: Vec<String> = as_object(as_object(container.get("resources")).get("limits"))
        .entries()
        .iter()
        .map(|(key, _)| key.clone())
        .filter(|resource| !resource.is_empty() && crate::js::utf16_len(resource) <= 253)
        .collect();
    limits.sort();
    limits.truncate(MAX_LIST_LENGTH);

    let mut block = Block::default();
    block.text("name", Some(name));
    block.text("list", Some(list.to_string()));
    block.flag("privileged", read_boolean(context.get("privileged")));
    block.flag(
        "allowPrivilegeEscalation",
        read_boolean(context.get("allowPrivilegeEscalation")),
    );
    block.texts("capabilitiesAdd", read_text_list(capabilities.get("add")));
    block.texts("capabilitiesDrop", read_text_list(capabilities.get("drop")));
    add_security_context_fields(&mut block, context, false);
    block.text("procMount", read_text(context.get("procMount")));
    block.flag(
        "readOnlyRootFilesystem",
        read_boolean(context.get("readOnlyRootFilesystem")),
    );
    block.flag(
        "windowsHostProcess",
        read_boolean(as_object(context.get("windowsOptions")).get("hostProcess")),
    );
    block.value(
        "hostPorts",
        (!host_ports.is_empty()).then_some(Value::Array(host_ports)),
    );
    block.value(
        "probeHosts",
        (!probe_hosts.is_empty()).then_some(Value::Array(probe_hosts)),
    );
    block.value(
        "secretEnv",
        (!secret_env.is_empty()).then_some(Value::Array(secret_env)),
    );
    block.texts(
        "secretEnvFrom",
        (!secret_env_from.is_empty()).then_some(secret_env_from),
    );
    block.texts("limits", (!limits.is_empty()).then_some(limits));
    Some(Value::Object(block.0))
}

fn read_volume(value: &Plain) -> Option<Value> {
    let volume = as_object(value);
    let name = read_text(volume.get("name")).filter(|name| !name.is_empty())?;
    // A volume has one source besides its name: the key that names it.
    let kind = volume
        .entries()
        .iter()
        .find(|(key, value)| key != "name" && *value != Plain::Null)
        .map(|(key, _)| key.clone())
        .unwrap_or_default();
    let mut block = Block::default();
    block.text("name", Some(name));
    block.text("type", Some(kind.clone()));
    if kind == "hostPath" {
        block.text(
            "hostPath",
            read_text(as_object(volume.get("hostPath")).get("path")),
        );
    }
    Some(Value::Object(block.0))
}

/// Truncates `text` to at most `max_bytes` UTF-8 bytes on a character boundary.
fn cap_utf8_bytes(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    (text[..end].to_string(), true)
}

/// `readPodSecurity`: the block, from a pod's spec as a plain object and its annotations.
pub fn read_pod_security(spec_value: &Plain, annotations: &Map<String, Value>) -> Value {
    let spec = as_object(spec_value);
    let context = as_object(spec.get("securityContext"));
    let mut is_truncated = false;
    let mut containers = Vec::new();
    for list in POD_SECURITY_CONTAINER_LISTS {
        for value in spec.get(list).items() {
            if let Some(container) = read_container(value, list) {
                if containers.len() < MAX_LIST_LENGTH {
                    containers.push(container);
                } else {
                    is_truncated = true;
                }
            }
        }
    }
    let mut volumes = Vec::new();
    for value in spec.get("volumes").items() {
        if let Some(volume) = read_volume(value) {
            if volumes.len() < MAX_LIST_LENGTH {
                volumes.push(volume);
            } else {
                is_truncated = true;
            }
        }
    }
    let mut sysctls = Vec::new();
    for sysctl in context.get("sysctls").items() {
        if let Some(name) = read_text(as_object(sysctl).get("name")).filter(|name| !name.is_empty())
        {
            if sysctls.len() < MAX_LIST_LENGTH {
                sysctls.push(name);
            } else {
                is_truncated = true;
            }
        }
    }
    let mut app_armor = Map::new();
    for (key, value) in annotations {
        if let (Some(container), Some(profile)) =
            (key.strip_prefix(APPARMOR_ANNOTATION_PREFIX), value.as_str())
        {
            if app_armor.len() >= MAX_LIST_LENGTH {
                is_truncated = true;
                continue;
            }
            if container.len() > MAX_APPARMOR_KEY_BYTES {
                is_truncated = true;
                continue;
            }
            let (capped_profile, profile_truncated) =
                cap_utf8_bytes(profile, MAX_APPARMOR_VALUE_BYTES);
            if profile_truncated {
                is_truncated = true;
            }
            app_armor.insert(container.to_string(), Value::String(capped_profile));
        }
    }

    let mut block = Block::default();
    block.number("version", Some(POD_SECURITY_BLOCK_VERSION as f64));
    block.flag("hostNetwork", read_boolean(spec.get("hostNetwork")));
    block.flag("hostPID", read_boolean(spec.get("hostPID")));
    block.flag("hostIPC", read_boolean(spec.get("hostIPC")));
    block.flag("hostUsers", read_boolean(spec.get("hostUsers")));
    block.text("osName", read_text(as_object(spec.get("os")).get("name")));
    block.flag(
        "automountServiceAccountToken",
        read_boolean(spec.get("automountServiceAccountToken")),
    );
    block.text("runtimeClassName", read_text(spec.get("runtimeClassName")));
    add_security_context_fields(&mut block, context, true);
    block.texts("sysctls", (!sysctls.is_empty()).then_some(sysctls));
    block.value(
        "appArmorAnnotations",
        (!app_armor.is_empty()).then_some(Value::Object(app_armor)),
    );
    block.flag("resourcesRead", Some(true));
    block.flag("truncated", is_truncated.then_some(true));
    block.value("containers", Some(Value::Array(containers)));
    block.value("volumes", Some(Value::Array(volumes)));
    Value::Object(block.0)
}

// ---------------------------------------------------------------------------
// A stored block read back (`toPodSecurity`): what the compliance scoring reads
// ---------------------------------------------------------------------------

/// `PodSecurityContainerList`: the list a container is in, as Kubernetes names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PodSecurityContainerList {
    /// `containers`.
    #[serde(rename = "containers")]
    Containers,
    /// `initContainers`.
    #[serde(rename = "initContainers")]
    InitContainers,
    /// `ephemeralContainers`.
    #[serde(rename = "ephemeralContainers")]
    EphemeralContainers,
}

impl PodSecurityContainerList {
    /// As Kubernetes names the list.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Containers => "containers",
            Self::InitContainers => "initContainers",
            Self::EphemeralContainers => "ephemeralContainers",
        }
    }

    /// The list of a name.
    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::Containers,
            Self::InitContainers,
            Self::EphemeralContainers,
        ]
        .into_iter()
        .find(|list| list.as_str() == value)
    }
}

/// `PodSecurityProbeHost`: a probe or a lifecycle hook that names a host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodSecurityProbeHost {
    /// `field`: from the container, "livenessProbe.httpGet.host".
    pub field: String,
    /// `host`.
    pub host: String,
}

/// `PodSecuritySecretEnv`: a secret a container reads into one environment variable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodSecuritySecretEnv {
    /// `variable`.
    pub variable: String,
    /// `secret`.
    pub secret: String,
}

/// `PodSecurityContainer`: what one container says, its securityContext as Kubernetes
/// names its fields. A field it does not set is `None`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PodSecurityContainer {
    /// `name`.
    pub name: String,
    /// `list`.
    pub list: PodSecurityContainerList,
    /// `privileged`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privileged: Option<bool>,
    /// `allowPrivilegeEscalation`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_privilege_escalation: Option<bool>,
    /// `capabilitiesAdd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities_add: Option<Vec<String>>,
    /// `capabilitiesDrop`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities_drop: Option<Vec<String>>,
    /// `runAsNonRoot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_as_non_root: Option<bool>,
    /// `runAsUser`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_as_user: Option<i64>,
    /// `seccompProfileType`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seccomp_profile_type: Option<String>,
    /// `appArmorProfileType`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_armor_profile_type: Option<String>,
    /// `seLinuxType`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub se_linux_type: Option<String>,
    /// `seLinuxUser`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub se_linux_user: Option<String>,
    /// `seLinuxRole`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub se_linux_role: Option<String>,
    /// `procMount`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proc_mount: Option<String>,
    /// `readOnlyRootFilesystem`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_root_filesystem: Option<bool>,
    /// `windowsHostProcess`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_host_process: Option<bool>,
    /// `hostPorts`: `ports[*].hostPort`, those that are set and not 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_ports: Option<Vec<i64>>,
    /// `probeHosts`: probes and lifecycle hooks that name a host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_hosts: Option<Vec<PodSecurityProbeHost>>,
    /// `secretEnv`: `env[*].valueFrom.secretKeyRef`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_env: Option<Vec<PodSecuritySecretEnv>>,
    /// `secretEnvFrom`: `envFrom[*].secretRef.name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_env_from: Option<Vec<String>>,
    /// `limits`: `resources.limits`' keys, read only into a block that says
    /// `resourcesRead` (#9875).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<Vec<String>>,
}

impl PodSecurityContainer {
    /// A container of the list that sets nothing: what a test starts from.
    pub fn new(name: &str, list: PodSecurityContainerList) -> Self {
        Self {
            name: name.to_string(),
            list,
            privileged: None,
            allow_privilege_escalation: None,
            capabilities_add: None,
            capabilities_drop: None,
            run_as_non_root: None,
            run_as_user: None,
            seccomp_profile_type: None,
            app_armor_profile_type: None,
            se_linux_type: None,
            se_linux_user: None,
            se_linux_role: None,
            proc_mount: None,
            read_only_root_filesystem: None,
            windows_host_process: None,
            host_ports: None,
            probe_hosts: None,
            secret_env: None,
            secret_env_from: None,
            limits: None,
        }
    }
}

/// `PodSecurityVolume`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PodSecurityVolume {
    /// `name`.
    pub name: String,
    /// `type`: the volume's source, as its spec names it (hostPath, configMap, nfs...).
    #[serde(rename = "type")]
    pub volume_type: String,
    /// `hostPath`: a hostPath volume's path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_path: Option<String>,
}

/// `PodSecurity`: what a pod says about its own security, as the block holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PodSecurity {
    /// `version`.
    pub version: i64,
    /// `hostNetwork`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_network: Option<bool>,
    /// `hostPID`.
    #[serde(default, rename = "hostPID", skip_serializing_if = "Option::is_none")]
    pub host_pid: Option<bool>,
    /// `hostIPC`.
    #[serde(default, rename = "hostIPC", skip_serializing_if = "Option::is_none")]
    pub host_ipc: Option<bool>,
    /// `hostUsers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_users: Option<bool>,
    /// `osName`: `spec.os.name` - "linux", "windows", or unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_name: Option<String>,
    /// `automountServiceAccountToken`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automount_service_account_token: Option<bool>,
    /// `runtimeClassName`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_class_name: Option<String>,
    /// `runAsNonRoot`: the pod's own securityContext.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_as_non_root: Option<bool>,
    /// `runAsUser`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_as_user: Option<i64>,
    /// `seccompProfileType`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seccomp_profile_type: Option<String>,
    /// `appArmorProfileType`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_armor_profile_type: Option<String>,
    /// `seLinuxType`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub se_linux_type: Option<String>,
    /// `seLinuxUser`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub se_linux_user: Option<String>,
    /// `seLinuxRole`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub se_linux_role: Option<String>,
    /// `sysctls`: `securityContext.sysctls[*].name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sysctls: Option<Vec<String>>,
    /// `windowsHostProcess`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_host_process: Option<bool>,
    /// `appArmorAnnotations`: the AppArmor profile by container, as Kubernetes set it
    /// before the field. A reader that goes through them takes them in the order Node
    /// read them from Postgres' jsonb ([`jsonb_key_order`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_armor_annotations: Option<BTreeMap<String, String>>,
    /// `resourcesRead`: whether its containers' limits were read (#9875).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources_read: Option<bool>,
    /// `truncated`: whether one of the pod's lists or AppArmor annotations exceeded caps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    /// `containers`.
    pub containers: Vec<PodSecurityContainer>,
    /// `volumes`.
    pub volumes: Vec<PodSecurityVolume>,
}

impl PodSecurity {
    /// A block of this version that sets nothing: what a test starts from.
    pub fn new(containers: Vec<PodSecurityContainer>, volumes: Vec<PodSecurityVolume>) -> Self {
        Self {
            version: POD_SECURITY_BLOCK_VERSION,
            host_network: None,
            host_pid: None,
            host_ipc: None,
            host_users: None,
            os_name: None,
            automount_service_account_token: None,
            runtime_class_name: None,
            run_as_non_root: None,
            run_as_user: None,
            seccomp_profile_type: None,
            app_armor_profile_type: None,
            se_linux_type: None,
            se_linux_user: None,
            se_linux_role: None,
            sysctls: None,
            windows_host_process: None,
            app_armor_annotations: None,
            resources_read: None,
            truncated: None,
            containers,
            volumes,
        }
    }
}

fn read_whole(value: &Plain) -> Option<i64> {
    // Exact: readInteger keeps safe integers only.
    #[allow(clippy::cast_possible_truncation)]
    read_integer(value).map(|number| number as i64)
}

fn read_stored_host_ports(value: &Plain) -> Option<Vec<i64>> {
    let ports: Vec<i64> = value
        .items()
        .iter()
        .filter_map(read_whole)
        .filter(|port| *port != 0)
        .collect();
    (!ports.is_empty()).then_some(ports)
}

fn read_stored_probe_hosts(value: &Plain) -> Option<Vec<PodSecurityProbeHost>> {
    let hosts: Vec<PodSecurityProbeHost> = value
        .items()
        .iter()
        .filter_map(|item| {
            let entry = as_object(item);
            let field = read_text(entry.get("field")).filter(|field| !field.is_empty())?;
            let host = read_text(entry.get("host")).filter(|host| !host.is_empty())?;
            Some(PodSecurityProbeHost { field, host })
        })
        .collect();
    (!hosts.is_empty()).then_some(hosts)
}

fn read_stored_secret_env(value: &Plain) -> Option<Vec<PodSecuritySecretEnv>> {
    let variables: Vec<PodSecuritySecretEnv> = value
        .items()
        .iter()
        .filter_map(|item| {
            let entry = as_object(item);
            let variable = read_text(entry.get("variable")).filter(|text| !text.is_empty())?;
            let secret = read_text(entry.get("secret")).filter(|text| !text.is_empty())?;
            Some(PodSecuritySecretEnv { variable, secret })
        })
        .collect();
    (!variables.is_empty()).then_some(variables)
}

fn read_stored_container(value: &Plain) -> Option<PodSecurityContainer> {
    let container = as_object(value);
    let name = read_text(container.get("name")).filter(|name| !name.is_empty())?;
    let list = container
        .get("list")
        .as_text()
        .and_then(PodSecurityContainerList::parse)?;
    Some(PodSecurityContainer {
        name,
        list,
        privileged: read_boolean(container.get("privileged")),
        allow_privilege_escalation: read_boolean(container.get("allowPrivilegeEscalation")),
        capabilities_add: read_text_list(container.get("capabilitiesAdd")),
        capabilities_drop: read_text_list(container.get("capabilitiesDrop")),
        run_as_non_root: read_boolean(container.get("runAsNonRoot")),
        run_as_user: read_whole(container.get("runAsUser")),
        seccomp_profile_type: read_text(container.get("seccompProfileType")),
        app_armor_profile_type: read_text(container.get("appArmorProfileType")),
        se_linux_type: read_text(container.get("seLinuxType")),
        se_linux_user: read_text(container.get("seLinuxUser")),
        se_linux_role: read_text(container.get("seLinuxRole")),
        proc_mount: read_text(container.get("procMount")),
        read_only_root_filesystem: read_boolean(container.get("readOnlyRootFilesystem")),
        windows_host_process: read_boolean(container.get("windowsHostProcess")),
        host_ports: read_stored_host_ports(container.get("hostPorts")),
        probe_hosts: read_stored_probe_hosts(container.get("probeHosts")),
        secret_env: read_stored_secret_env(container.get("secretEnv")),
        secret_env_from: read_text_list(container.get("secretEnvFrom")),
        limits: read_text_list(container.get("limits")),
    })
}

fn read_stored_volume(value: &Plain) -> Option<PodSecurityVolume> {
    let volume = as_object(value);
    let name = read_text(volume.get("name")).filter(|name| !name.is_empty())?;
    let volume_type = read_text(volume.get("type"))?;
    Some(PodSecurityVolume {
        name,
        volume_type,
        host_path: read_text(volume.get("hostPath")),
    })
}

/// The order Postgres' jsonb keeps an object's keys in, and so the order Node read a
/// stored object's keys in: shortest first, then by their bytes.
pub fn jsonb_key_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// `toPodSecurity`: a stored block read back, defensively - the version this server
/// knows, and every field of the type it should be; anything else is `None`, and the
/// pod reads as not evaluated rather than as one that sets nothing.
pub fn to_pod_security(value: &Value) -> Option<PodSecurity> {
    let plain = Plain::from_json(value);
    let block = as_object(&plain);
    if block.get("version") != &Plain::Number(POD_SECURITY_BLOCK_VERSION as f64)
        || !matches!(block.get("containers"), Plain::List(_))
        || !matches!(block.get("volumes"), Plain::List(_))
    {
        return None;
    }
    let containers = block
        .get("containers")
        .items()
        .iter()
        .filter_map(read_stored_container)
        .collect();
    let volumes = block
        .get("volumes")
        .items()
        .iter()
        .filter_map(read_stored_volume)
        .collect();
    let annotations: BTreeMap<String, String> = as_object(block.get("appArmorAnnotations"))
        .entries()
        .iter()
        .filter_map(|(container, profile)| {
            profile
                .as_text()
                .map(|profile| (container.clone(), profile.to_string()))
        })
        .collect();
    Some(PodSecurity {
        version: POD_SECURITY_BLOCK_VERSION,
        host_network: read_boolean(block.get("hostNetwork")),
        host_pid: read_boolean(block.get("hostPID")),
        host_ipc: read_boolean(block.get("hostIPC")),
        host_users: read_boolean(block.get("hostUsers")),
        os_name: read_text(block.get("osName")),
        automount_service_account_token: read_boolean(block.get("automountServiceAccountToken")),
        runtime_class_name: read_text(block.get("runtimeClassName")),
        run_as_non_root: read_boolean(block.get("runAsNonRoot")),
        run_as_user: read_whole(block.get("runAsUser")),
        seccomp_profile_type: read_text(block.get("seccompProfileType")),
        app_armor_profile_type: read_text(block.get("appArmorProfileType")),
        se_linux_type: read_text(block.get("seLinuxType")),
        se_linux_user: read_text(block.get("seLinuxUser")),
        se_linux_role: read_text(block.get("seLinuxRole")),
        sysctls: read_text_list(block.get("sysctls")),
        windows_host_process: read_boolean(block.get("windowsHostProcess")),
        app_armor_annotations: (!annotations.is_empty()).then_some(annotations),
        resources_read: (block.get("resourcesRead") == &Plain::Bool(true)).then_some(true),
        truncated: (block.get("truncated") == &Plain::Bool(true)).then_some(true),
        containers,
        volumes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plain::kv_list_to_plain;
    use serde_json::json;

    #[test]
    fn keeps_what_a_pod_says_about_its_security() {
        let spec: Value = serde_json::from_str(
            r#"{"values": [
            {"key": "hostNetwork", "value": {"boolValue": true}},
            {"key": "securityContext", "value": {"kvlistValue": {"values": [
                {"key": "runAsUser", "value": {"intValue": "1000"}},
                {"key": "sysctls", "value": {"arrayValue": {"values": [
                    {"kvlistValue": {"values": [{"key": "name", "value": {"stringValue": "net.ipv4.ip_forward"}}]}}
                ]}}}
            ]}}},
            {"key": "containers", "value": {"arrayValue": {"values": [
                {"kvlistValue": {"values": [
                    {"key": "name", "value": {"stringValue": "app"}},
                    {"key": "securityContext", "value": {"kvlistValue": {"values": [
                        {"key": "privileged", "value": {"boolValue": true}},
                        {"key": "capabilities", "value": {"kvlistValue": {"values": [
                            {"key": "add", "value": {"arrayValue": {"values": [{"stringValue": "NET_ADMIN"}]}}}
                        ]}}}
                    ]}}},
                    {"key": "ports", "value": {"arrayValue": {"values": [
                        {"kvlistValue": {"values": [{"key": "hostPort", "value": {"intValue": "8080"}}]}},
                        {"kvlistValue": {"values": [{"key": "hostPort", "value": {"intValue": "0"}}]}}
                    ]}}},
                    {"key": "env", "value": {"arrayValue": {"values": [
                        {"kvlistValue": {"values": [
                            {"key": "name", "value": {"stringValue": "TOKEN"}},
                            {"key": "valueFrom", "value": {"kvlistValue": {"values": [
                                {"key": "secretKeyRef", "value": {"kvlistValue": {"values": [
                                    {"key": "name", "value": {"stringValue": "creds"}}
                                ]}}}
                            ]}}}
                        ]}}
                    ]}}},
                    {"key": "resources", "value": {"kvlistValue": {"values": [
                        {"key": "limits", "value": {"kvlistValue": {"values": [
                            {"key": "memory", "value": {"stringValue": "1Gi"}},
                            {"key": "cpu", "value": {"stringValue": "1"}}
                        ]}}}
                    ]}}}
                ]}}
            ]}}},
            {"key": "volumes", "value": {"arrayValue": {"values": [
                {"kvlistValue": {"values": [
                    {"key": "name", "value": {"stringValue": "root"}},
                    {"key": "hostPath", "value": {"kvlistValue": {"values": [
                        {"key": "path", "value": {"stringValue": "/"}}
                    ]}}}
                ]}}
            ]}}}
        ]}"#,
        )
        .unwrap_or_default();
        let mut annotations = Map::new();
        annotations.insert(
            format!("{APPARMOR_ANNOTATION_PREFIX}app"),
            json!("runtime/default"),
        );
        let block = read_pod_security(&kv_list_to_plain(Some(&spec)), &annotations);
        assert_eq!(
            block,
            json!({
                "version": 1,
                "hostNetwork": true,
                "runAsUser": 1000,
                "sysctls": ["net.ipv4.ip_forward"],
                "appArmorAnnotations": {"app": "runtime/default"},
                "resourcesRead": true,
                "containers": [{
                    "name": "app",
                    "list": "containers",
                    "privileged": true,
                    "capabilitiesAdd": ["NET_ADMIN"],
                    "hostPorts": [8080],
                    "secretEnv": [{"variable": "TOKEN", "secret": "creds"}],
                    "limits": ["cpu", "memory"]
                }],
                "volumes": [{"name": "root", "type": "hostPath", "hostPath": "/"}]
            })
        );
    }

    #[test]
    fn caps_app_armor_annotations_and_marks_truncated_lists() {
        let mut containers = Vec::new();
        for i in 0..105 {
            containers.push(json!({ "name": format!("c-{i}") }));
        }
        let spec = Plain::from_json(&json!({ "containers": containers }));
        let mut annotations = Map::new();
        for i in 0..110 {
            annotations.insert(
                format!("{APPARMOR_ANNOTATION_PREFIX}c-{i}"),
                json!("a".repeat(900)),
            );
        }
        let block = read_pod_security(&spec, &annotations);
        assert_eq!(block["truncated"], json!(true));
        assert_eq!(
            block["containers"].as_array().map(Vec::len),
            Some(MAX_LIST_LENGTH)
        );
        let armor = block["appArmorAnnotations"].as_object();
        assert_eq!(armor.map(Map::len), Some(MAX_LIST_LENGTH));
        if let Some(armor) = armor {
            for val in armor.values() {
                assert!(val
                    .as_str()
                    .is_some_and(|s| s.len() <= MAX_APPARMOR_VALUE_BYTES));
            }
        }
        let parsed = to_pod_security(&block);
        assert_eq!(parsed.and_then(|p| p.truncated), Some(true));
    }
}
