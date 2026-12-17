//! What a pod says about its own security (#9627, Node's `KubernetesPodSecurity`):
//! one small block on a pod's stored spec (`spec.security`) holding exactly what the
//! Pod Security Standards and the CIS Kubernetes Benchmark read, with the names
//! Kubernetes gives them. A field the pod does not set is left out.

use crate::js::number_value;
use crate::plain::Plain;
use serde_json::{Map, Value};

/// `POD_SECURITY_BLOCK_VERSION`: raised when the block changes shape.
pub const POD_SECURITY_BLOCK_VERSION: i64 = 1;

/// The most entries of one list a block keeps.
const MAX_LIST_LENGTH: usize = 100;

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

/// `readPodSecurity`: the block, from a pod's spec as a plain object and its annotations.
pub fn read_pod_security(spec_value: &Plain, annotations: &Map<String, Value>) -> Value {
    let spec = as_object(spec_value);
    let context = as_object(spec.get("securityContext"));
    let mut containers = Vec::new();
    for list in POD_SECURITY_CONTAINER_LISTS {
        for value in spec.get(list).items() {
            if let Some(container) = read_container(value, list) {
                if containers.len() < MAX_LIST_LENGTH {
                    containers.push(container);
                }
            }
        }
    }
    let volumes: Vec<Value> = spec
        .get("volumes")
        .items()
        .iter()
        .filter_map(read_volume)
        .take(MAX_LIST_LENGTH)
        .collect();
    let sysctls: Vec<String> = context
        .get("sysctls")
        .items()
        .iter()
        .filter_map(|sysctl| read_text(as_object(sysctl).get("name")))
        .filter(|name| !name.is_empty())
        .take(MAX_LIST_LENGTH)
        .collect();
    let mut app_armor = Map::new();
    for (key, value) in annotations {
        if let (Some(container), Some(profile)) =
            (key.strip_prefix(APPARMOR_ANNOTATION_PREFIX), value.as_str())
        {
            app_armor.insert(container.to_string(), Value::String(profile.to_string()));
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
    block.value("containers", Some(Value::Array(containers)));
    block.value("volumes", Some(Value::Array(volumes)));
    Value::Object(block.0)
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
}
