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
    SsrfPolicy, TrustRoots,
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
    is_global_runner: bool,
) -> RunnerJobResult {
    let (success, output, error_message) = match act(
        payload,
        credential,
        timeout_ms,
        base_env,
        trust_roots,
        is_global_runner,
    )
    .await
    {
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

/// Kubernetes RFC 1123 DNS label (`^[a-z0-9]([-a-z0-9]*[a-z0-9])?$`, 1..=63).
fn is_k8s_dns_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && !value.starts_with('-')
        && !value.ends_with('-')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Kubernetes RFC 1123 DNS subdomain (1..=253 chars, dot-separated DNS labels).
fn is_k8s_dns_subdomain(value: &str) -> bool {
    !value.is_empty() && value.len() <= 253 && value.split('.').all(is_k8s_dns_label)
}

/// Cloud metadata hostnames refused on every Runner (global or self-hosted).
fn is_cloud_metadata_host(host: &str) -> bool {
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "metadata"
            | "metadata.google.internal"
            | "metadata.goog"
            | "metadata.azure.internal"
            | "metadata.tencentyun.com"
            | "instance-data"
            | "instance-data.ec2.internal"
    ) || lower.ends_with(".google.internal")
    {
        return true;
    }
    // Delegate to ou-http-kit's canonical forbidden hostname list, allowing localhost/cluster-local
    // on self-hosted runners (where global runners separately enforce full `SsrfPolicy::default()`).
    let is_local_cluster_or_loopback = lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "kubernetes"
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".svc")
        || lower.ends_with(".svc.cluster.local");
    !is_local_cluster_or_loopback && ou_http_kit::ssrf::is_forbidden_hostname(&lower)
}

/// Cloud metadata, link-local, unspecified, or IPv6-transition-encoded forbidden addresses refused
/// on every Runner (including self-hosted runners, while still allowing loopback & private cluster
/// IPs on self-hosted runners).
fn is_cloud_metadata_or_link_local(ip: IpAddr) -> bool {
    let canonical = ip.to_canonical();
    if canonical.is_loopback() {
        return false;
    }
    ou_http_kit::ssrf::classify_ip_with_k8s_host(ip, None)
        == ou_http_kit::ssrf::AddressTier::Forbidden
}

/// Validates the credential's `apiServerUrl` before building any workload path.
fn validate_api_server_url(raw: &str) -> Result<url::Url, String> {
    let url = url::Url::parse(raw).map_err(|_| "Invalid URL".to_string())?;
    match url.scheme() {
        "https" => {}
        "http" => {
            return Err("Kubernetes API server URL must use https://.".to_string());
        }
        other => {
            return Err(format!("Unsupported protocol {other}:"));
        }
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("Invalid URL".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Kubernetes API server URL must not include userinfo.".to_string());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(
            "Kubernetes API server URL must not include a query string or fragment.".to_string(),
        );
    }
    Ok(url)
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
    is_global_runner: bool,
}

/// What the step did, or why it did not, in Node's words.
async fn act(
    payload: &Value,
    credential: &Value,
    timeout_ms: u64,
    base_env: &BTreeMap<String, String>,
    trust_roots: &TrustRoots,
    is_global_runner: bool,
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
    let namespace = text(payload, "namespace");
    let name = text(payload, "workloadName");
    let workload = Workload {
        api_server_url,
        token,
        ca_certificate: Some(text(credential, "caCertificate")).filter(|ca| !ca.is_empty()),
        kind,
        plural,
        namespace,
        name,
        timeout_ms,
        base_env,
        trust_roots,
        is_global_runner,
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

/// Validates namespace and workload name right before sending a PATCH.
fn validate_workload_names(workload: &Workload<'_>) -> Result<(), String> {
    if !is_k8s_dns_label(&workload.namespace) {
        return Err("Kubernetes namespace must be a valid DNS label.".to_string());
    }
    if !is_k8s_dns_subdomain(&workload.name) {
        return Err("Kubernetes workload name must be a valid DNS subdomain.".to_string());
    }
    Ok(())
}

/// A rolling restart: the pod template's annotation changed, as `kubectl
/// rollout restart` changes it.
async fn restart(workload: &Workload<'_>) -> Result<String, String> {
    validate_workload_names(workload)?;
    let restarted_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let body = serde_json::json!({
        "spec": {"template": {"metadata": {"annotations": {"oneuptime.com/restartedAt": restarted_at}}}}
    });
    patch(workload, &resource_url(workload, "")?, body.to_string()).await?;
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
    validate_workload_names(workload)?;
    let replicas = js_number_text(replicas);
    let body = format!("{{\"spec\":{{\"replicas\":{replicas}}}}}");
    patch(workload, &resource_url(workload, "/scale")?, body).await?;
    Ok(format!(
        "Scaled {} {}/{} to {replicas} replica(s).",
        workload.kind.to_lowercase(),
        workload.namespace,
        workload.name
    ))
}

/// The workload's resource under the API server's URL, as Node's
/// `resourceUrl` makes it, after validating the base URL and names.
fn resource_url(workload: &Workload<'_>, subresource: &str) -> Result<url::Url, String> {
    let base = validate_api_server_url(&workload.api_server_url)?;
    let raw = format!(
        "{}/apis/apps/v1/namespaces/{}/{}/{}{subresource}",
        base.as_str().trim_end_matches('/'),
        encode_uri_component(&workload.namespace),
        workload.plural,
        encode_uri_component(&workload.name)
    );
    url::Url::parse(&raw).map_err(|_| "Invalid URL".to_string())
}

/// Verifies target host and resolved IPs against SSRF / cloud-metadata rules.
fn check_target_egress(
    host: &str,
    addresses: &[IpAddr],
    is_global_runner: bool,
) -> Result<(), String> {
    if is_cloud_metadata_host(host)
        || addresses
            .iter()
            .copied()
            .any(is_cloud_metadata_or_link_local)
    {
        return Err(
            "Kubernetes API server address points to a blocked link-local or cloud metadata endpoint."
                .to_string(),
        );
    }
    if is_global_runner {
        let policy = SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        policy
            .validate_host_and_ips(host, addresses)
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}

/// One PATCH of `body` to `url`, as Node's `patchApiServer` sends it; a
/// failure in axios's words, or the API server's answer if it is no 2xx
/// (`describeFailure`).
async fn patch(workload: &Workload<'_>, url: &url::Url, body: String) -> Result<(), String> {
    let target_host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    let target_port = url.port_or_known_default().unwrap_or(443);
    if is_cloud_metadata_host(target_host) {
        return Err(
            "Kubernetes API server address points to a blocked link-local or cloud metadata endpoint."
                .to_string(),
        );
    }
    if let Ok(ip) = target_host.parse::<IpAddr>() {
        check_target_egress(target_host, &[ip], workload.is_global_runner)?;
    } else if workload.is_global_runner {
        let policy = SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        };
        policy
            .validate_hostname(target_host)
            .map_err(|err| err.to_string())?;
    }

    let check = CertificateCheck::of_process();
    let tls = match &workload.ca_certificate {
        Some(ca) => node_tls_config_trusting(check, ca)?,
        None => node_tls_config_with(check, workload.trust_roots)?,
    };
    // Through the proxy, the proxy is what is dialled, and it looks the API
    // server up itself. On a global runner, still check the target host's IPs.
    let proxy = ProxyConfig::from_map(workload.base_env)
        .proxy_for(url)
        .map_err(|problem| problem.to_string())?;
    if proxy.is_some() && workload.is_global_runner && target_host.parse::<IpAddr>().is_err() {
        let target_ips = look_up(target_host, target_port).await?;
        check_target_egress(target_host, &target_ips, true)?;
    }
    let dialled_url = proxy.as_ref().unwrap_or(url);
    let host = dialled_url
        .host_str()
        .unwrap_or_default()
        .trim_matches(['[', ']']);
    let port = dialled_url.port_or_known_default().unwrap_or_default();
    let addresses = match host.parse::<IpAddr>() {
        Ok(address) => vec![address],
        Err(_) => look_up(host, port).await?,
    };
    if proxy.is_none() {
        check_target_egress(host, &addresses, workload.is_global_runner)?;
    }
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
        .patch(url.clone())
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dns_label_and_subdomain_validation_rejects_traversal_and_delimiters() {
        assert!(is_k8s_dns_label("default"));
        assert!(is_k8s_dns_label("kube-system"));
        assert!(is_k8s_dns_label("n"));
        for bad in [
            "", ".", "..", "a/b", "a b", "Default", "-bad", "bad-", "a.b",
        ] {
            assert!(!is_k8s_dns_label(bad), "namespace should reject {bad:?}");
        }

        assert!(is_k8s_dns_subdomain("web"));
        assert!(is_k8s_dns_subdomain("app.v1.prod"));
        for bad in [
            "", ".", "..", ".a", "a.", "a..b", "a/b", "x?y#z", "Web", "-bad", "bad-",
        ] {
            assert!(
                !is_k8s_dns_subdomain(bad),
                "workloadName should reject {bad:?}"
            );
        }
    }

    #[test]
    fn api_server_url_validation_requires_https_without_userinfo_query_or_fragment() {
        assert!(validate_api_server_url("https://k8s.example.com:6443").is_ok());
        assert!(validate_api_server_url("https://10.96.0.1:443/k8s/c-1/").is_ok());

        for (raw, expected_sub) in [
            ("http://127.0.0.1:6443", "must use https://"),
            ("ftp://127.0.0.1:9", "Unsupported protocol ftp:"),
            ("https://user:pass@k8s.example.com:6443", "userinfo"),
            ("https://k8s.example.com:6443/?foo=bar", "query string"),
            ("https://k8s.example.com:6443/#frag", "fragment"),
            ("not a url", "Invalid URL"),
        ] {
            let err = validate_api_server_url(raw).err().unwrap_or_default();
            assert!(
                err.contains(expected_sub),
                "{raw}: expected {expected_sub:?}, got {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn global_runner_blocks_private_loopback_and_metadata_api_servers() {
        let payload = json!({
            "action": "RestartWorkload",
            "workloadKind": "Deployment",
            "namespace": "default",
            "workloadName": "web",
        });
        let env = BTreeMap::new();
        let roots = TrustRoots::web_pki();
        for url in [
            "https://127.0.0.1:6443",
            "https://[::1]:6443",
            "https://10.0.0.1:6443",
            "https://192.168.1.10:6443",
            "https://169.254.169.254",
            "https://[fd00:ec2::254]",
            "https://metadata.google.internal",
        ] {
            let cred = json!({ "apiServerUrl": url, "token": "tok" });
            let res = execute(&payload, &cred, 5_000, &env, &roots, true).await;
            assert!(!res.success, "global runner must block {url}");
        }
    }

    #[tokio::test]
    async fn self_hosted_runner_still_blocks_cloud_metadata_and_link_local() {
        let payload = json!({
            "action": "RestartWorkload",
            "workloadKind": "Deployment",
            "namespace": "default",
            "workloadName": "web",
        });
        let env = BTreeMap::new();
        let roots = TrustRoots::web_pki();
        for url in [
            "https://169.254.169.254",
            "https://[fe80::1]:6443",
            "https://[fd00:ec2::254]",
            "https://[fd00:ec2::253]",
            "https://[fd20:ce::254]",
            "https://[64:ff9b::169.254.169.254]",
            "https://[2002:a9fe:a9fe::]",
            "https://metadata",
            "https://metadata.google.internal",
            "https://foo.google.internal",
            "https://instance-data.ec2.internal",
            "https://metadata.azure.internal",
            "https://metadata.tencentyun.com",
            "https://100.100.100.200",
        ] {
            let cred = json!({ "apiServerUrl": url, "token": "tok" });
            let res = execute(&payload, &cred, 5_000, &env, &roots, false).await;
            assert!(!res.success, "self-hosted runner must block {url}");
            assert!(
                res.error_message
                    .as_deref()
                    .is_some_and(|m| m.contains("cloud metadata")),
                "{url}: {:?}",
                res.error_message
            );
        }
    }
}
