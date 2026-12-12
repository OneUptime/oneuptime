//! The cluster a kubectl step reaches, as Node's `KubectlExecutor`
//! (Runner/Services/KubectlExecutor.ts) gives it one: the API server and
//! token of the job's credential, or, for the Kubernetes agent's in-cluster
//! Runner alone, its pod's own ServiceAccount; written out as a kubeconfig
//! of the step's own, which kubectl reads with nothing else of this host's.

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use url::Url;

/// Where a pod's ServiceAccount is mounted (Node's `SERVICE_ACCOUNT_DIR`).
pub const SERVICE_ACCOUNT_DIR: &str = "/var/run/secrets/kubernetes.io/serviceaccount";

/// Node's `REQUEST_TIMEOUT_HEADROOM_MS`: what kubectl's own request timeout
/// leaves of the step's time, so kubectl says what went wrong before it is
/// killed ...
const REQUEST_TIMEOUT_HEADROOM_MS: u64 = 3_000;
/// ... and never under this (Node's `MIN_REQUEST_TIMEOUT_MS`).
const MIN_REQUEST_TIMEOUT_MS: u64 = 100;

/// The proxy settings kubectl honours, handed on to a command that reaches
/// its API server through a credential (Node's `PROXY_ENV_NAMES`).
const PROXY_ENV_NAMES: [&str; 6] = [
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "NO_PROXY",
    "no_proxy",
];

/// The job keys a server may name a kubectl job's cluster with (Node's
/// `PAYLOAD_CLUSTER_IDENTIFIER_KEYS`).
const PAYLOAD_CLUSTER_IDENTIFIER_KEYS: [&str; 3] = [
    "clusterIdentifier",
    "kubernetesClusterIdentifier",
    "clusterName",
];

/// The `--request-timeout` for a command with `timeout_in_ms` to run in,
/// as Node's `getRequestTimeoutMs`: 30s gives 24s, 120s gives 96s, 1s
/// gives 500ms.
pub fn kubectl_request_timeout_ms(timeout_in_ms: u64) -> u64 {
    let with_headroom = timeout_in_ms
        .saturating_sub(REQUEST_TIMEOUT_HEADROOM_MS)
        .min(timeout_in_ms.saturating_mul(4) / 5);
    with_headroom
        .max(timeout_in_ms / 2)
        .max(MIN_REQUEST_TIMEOUT_MS)
}

/// A request timeout as kubectl takes it (Node's `formatRequestTimeout`):
/// whole seconds from two seconds up, milliseconds below.
pub fn format_request_timeout(ms: u64) -> String {
    if ms >= 2_000 {
        format!("{}s", ms / 1_000)
    } else {
        format!("{ms}ms")
    }
}

/// Whether `args` gives the long flag `--name` (Node's `hasFlag`: kubectl
/// reads "_" as "-" in a flag's name).
pub(crate) fn has_long_flag(args: &[String], name: &str) -> bool {
    let flag = format!("--{name}");
    args.iter().any(|arg| {
        let normalized = arg.replace('_', "-");
        normalized == flag || normalized.starts_with(&format!("{flag}="))
    })
}

/// A minimal kubeconfig for a bearer token (Node's `buildKubeconfig`). The
/// CA, when given, verifies the API server; without one kubectl uses the
/// host's trust store, never no verification.
pub fn build_kubeconfig(api_server_url: &str, token: &str, ca_certificate: Option<&str>) -> String {
    let mut lines = vec![
        "apiVersion: v1".to_string(),
        "kind: Config".to_string(),
        "clusters:".to_string(),
        "- name: oneuptime".to_string(),
        "  cluster:".to_string(),
        format!("    server: {}", yaml_string(api_server_url)),
    ];
    if let Some(ca) = ca_certificate.filter(|ca| !ca.is_empty()) {
        lines.push(format!(
            "    certificate-authority-data: {}",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, ca)
        ));
    }
    lines.extend([
        "users:".to_string(),
        "- name: oneuptime".to_string(),
        "  user:".to_string(),
        format!("    token: {}", yaml_string(token)),
        "contexts:".to_string(),
        "- name: oneuptime".to_string(),
        "  context:".to_string(),
        "    cluster: oneuptime".to_string(),
        "    user: oneuptime".to_string(),
        "current-context: oneuptime".to_string(),
    ]);
    format!("{}\n", lines.join("\n"))
}

/// The pod's own ServiceAccount as a kubeconfig (Node's
/// `buildInClusterKubeconfig`): the token and CA by path, never copied, and
/// the pod's own namespace as the context's, so a command without `-n`
/// lands where the write scope assumes it does.
pub fn build_in_cluster_kubeconfig(
    server_url: &str,
    service_account_dir: &Path,
    namespace: Option<&str>,
) -> String {
    let path = |name: &str| yaml_string(&service_account_dir.join(name).display().to_string());
    let mut lines = vec![
        "apiVersion: v1".to_string(),
        "kind: Config".to_string(),
        "clusters:".to_string(),
        "- name: in-cluster".to_string(),
        "  cluster:".to_string(),
        format!("    server: {}", yaml_string(server_url)),
        format!("    certificate-authority: {}", path("ca.crt")),
        "users:".to_string(),
        "- name: in-cluster".to_string(),
        "  user:".to_string(),
        format!("    tokenFile: {}", path("token")),
        "contexts:".to_string(),
        "- name: in-cluster".to_string(),
        "  context:".to_string(),
        "    cluster: in-cluster".to_string(),
        "    user: in-cluster".to_string(),
    ];
    if let Some(namespace) = namespace.filter(|namespace| !namespace.is_empty()) {
        lines.push(format!("    namespace: {}", yaml_string(namespace)));
    }
    lines.push("current-context: in-cluster".to_string());
    format!("{}\n", lines.join("\n"))
}

/// A value as Node writes one into a kubeconfig: `JSON.stringify`, which
/// YAML reads as a double-quoted string.
fn yaml_string(value: &str) -> String {
    Value::String(value.to_string()).to_string()
}

/// `https://host:port` for the in-cluster API server, an IPv6 host in
/// brackets (Node's `formatInClusterServerUrl`).
pub fn format_in_cluster_server_url(host: &str, port: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("https://[{host}]:{port}")
    } else {
        format!("https://{host}:{port}")
    }
}

/// The in-cluster API server as the Runner's environment names it
/// (`KUBERNETES_SERVICE_HOST`, `KUBERNETES_SERVICE_PORT`), when it does.
pub(crate) fn in_cluster_api_server(env: &BTreeMap<String, String>) -> Option<(String, String)> {
    let read = |name: &str| {
        env.get(name)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    Some((
        read("KUBERNETES_SERVICE_HOST")?,
        read("KUBERNETES_SERVICE_PORT")?,
    ))
}

/// The API server a credential points at, for messages: its scheme, host
/// and port, never a path, a query or a user (Node's `describeApiServer`:
/// `${protocol}//${host}`, the host empty when the address has none).
pub(crate) fn describe_api_server(api_server_url: &str) -> String {
    match Url::parse(api_server_url) {
        Ok(url) => {
            let host = url.host_str().unwrap_or_default();
            match url.port() {
                Some(port) => format!("{}://{host}:{port}", url.scheme()),
                None => format!("{}://{host}", url.scheme()),
            }
        }
        Err(_) => "the API server named in the Kubernetes credential".to_string(),
    }
}

/// A cluster identifier as every comparison reads it: trimmed, lower-case
/// (Node's `normalizeKubernetesClusterIdentifier`).
pub(crate) fn normalize_cluster_identifier(value: &str) -> String {
    value.trim().to_lowercase()
}

/// The cluster a kubectl job names (Node's `getPayloadClusterIdentifier`):
/// "" when it names none, which never matches anything.
pub(crate) fn payload_cluster_identifier(payload: &Value) -> String {
    PAYLOAD_CLUSTER_IDENTIFIER_KEYS
        .iter()
        .filter_map(|key| payload.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .find(|value| !value.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// The environment kubectl runs with (Node's `buildSpawnEnv`): built from
/// nothing but what the command needs, whatever this host's environment
/// holds. Its private, empty HOME and cache, no kuberc to rewrite an argv
/// the policy approved, its own kubeconfig, and, with a credential, this
/// host's proxy settings.
pub(crate) fn kubectl_environment(
    base_env: &BTreeMap<String, String>,
    dir: &Path,
    uses_credential: bool,
) -> BTreeMap<String, String> {
    let at = |name: &str| dir.join(name).display().to_string();
    let mut env = BTreeMap::from([
        (
            "PATH".to_string(),
            base_env
                .get("PATH")
                .filter(|path| !path.is_empty())
                .cloned()
                .unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".to_string()),
        ),
        ("HOME".to_string(), at("home")),
        ("KUBECACHEDIR".to_string(), at("cache")),
        ("KUBERC".to_string(), "off".to_string()),
        ("KUBECTL_KUBERC".to_string(), "false".to_string()),
        ("KUBECONFIG".to_string(), at("config")),
    ]);
    if uses_credential {
        for name in PROXY_ENV_NAMES {
            if let Some(value) = base_env.get(name).filter(|value| !value.is_empty()) {
                env.insert(name.to_string(), value.clone());
            }
        }
    }
    env
}
