//! Node's `KubernetesExecutor` (Runner/Services/KubernetesExecutor.ts): a
//! Kubernetes step written as an action, the restart or scale of a
//! Deployment, StatefulSet or DaemonSet, sent as the one PATCH it is to the
//! API server the credential names, with the token it carries. The API
//! server's certificate is checked against the cluster CA the credential
//! carries, or the web PKI roots without one; the request goes through the
//! outbound proxy the Runner's environment names, or straight to the API
//! server. Every refusal and failure reads as Node's.
//!
//! A redirect is not followed: the PATCH goes to the API server the step
//! names, and a redirect is reported as its answer (Node's axios follows
//! one, PATCH and token included).

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use ou_http_kit::{
    certificate_name_mismatch, connecting_within, node_dial_order, node_tls_config_trusting,
    node_tls_config_with, pinned_client_direct, unanswered_reason, CertificateCheck, ProxyConfig,
    TrustRoots,
};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use serde_json::Value;

use crate::governance::RunnerJobResult;
use crate::js_json::{encode_uri_component, js_number_text, js_text_or_empty};

/// How much of a refusal's body is kept to find the API server's message
/// in; the rest is read and let go.
const MAX_FAILURE_BODY_BYTES: usize = 1024 * 1024;

/// A step written as an action, on the credential the server resolved for
/// it, its PATCH answered within `timeout_ms` of quiet on the connection
/// (none for 0), as Node's `KubernetesExecutor.execute` runs it. An API
/// server whose credential names no CA must chain to `trust_roots`, the
/// Runner's, as Node's default agent's must.
pub(crate) async fn execute(
    payload: &Value,
    credential: &Value,
    timeout_ms: u64,
    base_env: &BTreeMap<String, String>,
    trust_roots: &TrustRoots,
) -> RunnerJobResult {
    let (success, output, error_message) =
        match act(payload, credential, timeout_ms, base_env, trust_roots).await {
            Ok(output) => (true, output, None),
            Err(message) => (false, String::new(), Some(message)),
        };
    RunnerJobResult {
        success,
        output,
        structured_output: None,
        exit_code: None,
        error_message,
    }
}

/// The resource a Deployment, StatefulSet or DaemonSet is, by its kind.
/// Node looks the kind up in an object, where a name every object has
/// (`constructor`, `toString`, ...) passes for a kind and is PATCHed at a
/// path made of a function's source; only the three kinds pass here.
fn plural(kind: &str) -> Option<&'static str> {
    match kind {
        "Deployment" => Some("deployments"),
        "StatefulSet" => Some("statefulsets"),
        "DaemonSet" => Some("daemonsets"),
        _ => None,
    }
}

/// The API server, the credential and the workload a step acts on.
struct Workload<'a> {
    api_server_url: String,
    token: String,
    ca_certificate: Option<String>,
    kind: String,
    plural: &'static str,
    namespace: String,
    name: String,
    timeout_ms: u64,
    base_env: &'a BTreeMap<String, String>,
    trust_roots: &'a TrustRoots,
}

/// What the step did, or why it did not, in Node's words.
async fn act(
    payload: &Value,
    credential: &Value,
    timeout_ms: u64,
    base_env: &BTreeMap<String, String>,
    trust_roots: &TrustRoots,
) -> Result<String, String> {
    let text = |value: &Value, name: &str| js_text_or_empty(value.get(name));
    let api_server_url = text(credential, "apiServerUrl");
    let token = text(credential, "token");
    if api_server_url.is_empty() || token.is_empty() {
        return Err("Kubernetes credential is missing an API server URL or token.".to_string());
    }
    let action = text(payload, "action");
    let kind = text(payload, "workloadKind");
    let Some(plural) = plural(&kind) else {
        return Err(format!("Unsupported workload kind: {kind}"));
    };
    let workload = Workload {
        api_server_url,
        token,
        ca_certificate: Some(text(credential, "caCertificate")).filter(|ca| !ca.is_empty()),
        kind,
        plural,
        namespace: text(payload, "namespace"),
        name: text(payload, "workloadName"),
        timeout_ms,
        base_env,
        trust_roots,
    };
    match action.as_str() {
        "RestartWorkload" => restart(&workload).await,
        "ScaleWorkload" => {
            let replicas = payload
                .get("replicas")
                .and_then(Value::as_f64)
                .filter(|replicas| *replicas >= 0.0)
                .ok_or_else(|| "Scale action needs a replica count of zero or more.".to_string())?;
            scale(&workload, replicas).await
        }
        _ => Err(format!("Unsupported Kubernetes action: {action}")),
    }
}

/// A rolling restart: the pod template's annotation changed, as `kubectl
/// rollout restart` changes it.
async fn restart(workload: &Workload<'_>) -> Result<String, String> {
    let restarted_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let body = serde_json::json!({
        "spec": {"template": {"metadata": {"annotations": {"oneuptime.com/restartedAt": restarted_at}}}}
    });
    patch(workload, &resource_url(workload, ""), body.to_string()).await?;
    Ok(format!(
        "Restarted {} {}/{} at {restarted_at}.",
        workload.kind.to_lowercase(),
        workload.namespace,
        workload.name
    ))
}

/// The workload's replica count set, through its scale subresource. A
/// DaemonSet runs one pod per node, and has none.
async fn scale(workload: &Workload<'_>, replicas: f64) -> Result<String, String> {
    if workload.kind == "DaemonSet" {
        return Err(
            "A DaemonSet cannot be scaled \u{2014} it runs one pod per node. Restart it instead."
                .to_string(),
        );
    }
    let replicas = js_number_text(replicas);
    let body = format!("{{\"spec\":{{\"replicas\":{replicas}}}}}");
    patch(workload, &resource_url(workload, "/scale"), body).await?;
    Ok(format!(
        "Scaled {} {}/{} to {replicas} replica(s).",
        workload.kind.to_lowercase(),
        workload.namespace,
        workload.name
    ))
}

/// The workload's resource under the API server's URL, as Node's
/// `resourceUrl` makes it.
fn resource_url(workload: &Workload<'_>, subresource: &str) -> String {
    format!(
        "{}/apis/apps/v1/namespaces/{}/{}/{}{subresource}",
        workload.api_server_url.trim_end_matches('/'),
        encode_uri_component(&workload.namespace),
        workload.plural,
        encode_uri_component(&workload.name)
    )
}

/// One PATCH of `body` to `url`, as Node's `patchApiServer` sends it; a
/// failure in axios's words, or the API server's answer if it is no 2xx
/// (`describeFailure`).
async fn patch(workload: &Workload<'_>, url: &str, body: String) -> Result<(), String> {
    let url = url::Url::parse(url).map_err(|_| "Invalid URL".to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("Unsupported protocol {}:", url.scheme()));
    }
    let check = CertificateCheck::of_process();
    let tls = match &workload.ca_certificate {
        Some(ca) => node_tls_config_trusting(check, ca)?,
        None => node_tls_config_with(check, workload.trust_roots)?,
    };
    // Through the proxy, the proxy is what is dialled, and it looks the API
    // server up itself.
    let proxy = ProxyConfig::from_map(workload.base_env)
        .proxy_for(&url)
        .map_err(|problem| problem.to_string())?;
    let dialled_url = proxy.as_ref().unwrap_or(&url);
    let host = dialled_url
        .host_str()
        .unwrap_or_default()
        .trim_matches(['[', ']']);
    let port = dialled_url.port_or_known_default().unwrap_or_default();
    let addresses = match host.parse::<IpAddr>() {
        Ok(address) => vec![address],
        Err(_) => look_up(host, port).await?,
    };
    let dialled = node_dial_order(&addresses, port);
    let builder = tls
        .onto(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none());
    let mut builder = pinned_client_direct(builder, host, addresses);
    if workload.timeout_ms > 0 {
        let quiet = Duration::from_millis(workload.timeout_ms);
        builder = connecting_within(builder, quiet)
            .read_timeout(quiet)
            .timeout(quiet);
    }
    if let Some(proxy) = proxy.and_then(|proxy| reqwest::Proxy::all(proxy.as_str()).ok()) {
        builder = builder.proxy(proxy);
    }
    let failed = |error: reqwest::Error| request_failure(&error, &dialled, workload.timeout_ms);
    let client = builder.build().map_err(failed)?;
    let mut response = client
        .patch(url)
        .header(ACCEPT, "application/json, text/plain, */*")
        .header(CONTENT_TYPE, "application/strategic-merge-patch+json")
        .header(
            AUTHORIZATION,
            header_bytes(&format!("Bearer {}", workload.token)),
        )
        .body(body)
        .send()
        .await
        .map_err(failed)?;
    let status = response.status().as_u16();
    let mut kept = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "stream has been aborted".to_string())?
    {
        let room = MAX_FAILURE_BODY_BYTES
            .saturating_sub(kept.len())
            .min(chunk.len());
        kept.extend_from_slice(&chunk[..room]);
        if kept.len() >= MAX_FAILURE_BODY_BYTES {
            break;
        }
    }
    match status {
        200..=299 => Ok(()),
        _ => Err(describe_failure(status, &kept)),
    }
}

/// The addresses `host` has, as Node's lookup finds them.
async fn look_up(host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
    let found: Vec<IpAddr> = tokio::net::lookup_host((host, port))
        .await
        .map(|addresses| addresses.map(|address: SocketAddr| address.ip()).collect())
        .unwrap_or_default();
    match found.is_empty() {
        true => Err(format!("getaddrinfo ENOTFOUND {host}")),
        false => Ok(found),
    }
}

/// Why the PATCH got no answer, in axios's words: its timeout, a
/// certificate it refused, or how the connection failed.
fn request_failure(error: &reqwest::Error, dialled: &[SocketAddr], timeout_ms: u64) -> String {
    if error.is_timeout() {
        return format!("timeout of {timeout_ms}ms exceeded");
    }
    match certificate_name_mismatch(error) {
        Some(mismatch) => mismatch.to_string(),
        None => unanswered_reason(error, dialled).to_string(),
    }
}

/// A header's value as axios sends it: without the characters a header
/// cannot carry (controls, and any past U+00FF), trimmed of spaces and
/// tabs, each character one byte.
fn header_bytes(value: &str) -> Vec<u8> {
    let bytes: Vec<u8> = value
        .chars()
        .filter_map(|character| u8::try_from(u32::from(character)).ok())
        .filter(|byte| *byte == b'\t' || (0x20..0x7f).contains(byte) || *byte >= 0x80)
        .collect();
    bytes.trim_ascii().to_vec()
}

/// Node's `describeFailure`: the API server's own message, which names the
/// role binding to widen, else its status.
fn describe_failure(status: u16, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let message = serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text))
        .ok()
        .and_then(|body| {
            body.get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|message| !message.is_empty());
    match message {
        Some(message) => format!("Kubernetes API {status}: {message}"),
        None => format!("Kubernetes API returned {status}."),
    }
}
