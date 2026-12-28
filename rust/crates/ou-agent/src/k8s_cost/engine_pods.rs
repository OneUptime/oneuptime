//! The Prometheus that a cost engine reads, as the engine's own pods are told in their environment.

use super::engines::{addresses_in, listed, SERVICES};
use super::services::TRUSTED_COST_ENGINE_NAMESPACES;
use crate::k8s_logs::api::{answer_to, KubernetesApi};
use reqwest::StatusCode;
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use url::Url;

/// Where OpenCost and Kubecost 2 read their Prometheus.
const PROMETHEUS: &str = "PROMETHEUS_SERVER_ENDPOINT";
/// What they call this cluster there, and the label that holds the name.
const CLUSTER: &str = "CLUSTER_ID";
const CLUSTER_LABEL: &str = "PROM_CLUSTER_ID_LABEL";

/// How the community's chart labels the Service of its Prometheus, which Kubecost 2 brings along.
const PROMETHEUS_OF_KUBECOST: [&str; 2] = [
    "app=prometheus,component=server",
    "app.kubernetes.io/name=prometheus,app.kubernetes.io/component=server",
];

/// An address at which there may be a Prometheus with the memory of this cluster's containers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Place {
    pub(super) url: String,
    /// Where the address was read.
    pub(super) found_in: String,
    /// The label by which the engine tells the clusters there apart, if it was told one.
    pub(super) cluster_label: Option<String>,
    /// What the engine calls this cluster there.
    pub(super) cluster: Option<String>,
}

fn is_blocked_metadata_v4(v4: Ipv4Addr) -> bool {
    let [a, b, c, d] = v4.octets();
    a == 0
        || (a == 169 && b == 254)
        || (a == 100 && b == 100 && c == 100 && d == 200)
        || (a == 168 && b == 63 && c == 129 && d == 16)
        || (a == 192 && b == 0 && c == 0 && d == 192)
}

fn is_blocked_metadata_or_link_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_metadata_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_metadata_v4(mapped);
            }
            let segs = v6.segments();
            v6.is_unspecified()
                || (segs[0] & 0xffc0) == 0xfe80
                || v6 == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254)
        }
    }
}

fn is_blocked_metadata_host(host: &str) -> bool {
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "metadata.google.internal"
            | "metadata.goog"
            | "metadata.azure.internal"
            | "metadata.tencentyun.com"
            | "instance-data"
    )
}

fn is_valid_k8s_dns_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Whether `host` is an in-cluster Kubernetes Service DNS name for a pod-discovered
/// Prometheus endpoint: `<svc>.<ns>.svc` / `<svc>.<ns>.svc.cluster.local`, or short form
/// `<svc>.<ns>` where `<ns>` is the engine's own namespace or a trusted monitoring namespace.
fn is_in_cluster_prometheus_host(host: &str, engine_namespace: &str) -> bool {
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") || lower.parse::<IpAddr>().is_ok() {
        return false;
    }
    let parts: Vec<&str> = lower.split('.').collect();
    match parts[..] {
        [name, ns, "svc"] | [name, ns, "svc", "cluster", "local"] => {
            is_valid_k8s_dns_label(name) && is_valid_k8s_dns_label(ns)
        }
        [name, ns] => {
            is_valid_k8s_dns_label(name)
                && is_valid_k8s_dns_label(ns)
                && (ns == engine_namespace
                    || TRUSTED_COST_ENGINE_NAMESPACES.contains(&ns)
                    || ns == "prometheus"
                    || ns == "prometheus-system")
        }
        _ => false,
    }
}

/// The address of a Prometheus without a slash at its end, or why the agent cannot ask it. That
/// never repeats the address, which may hold a password.
pub(super) fn usable(address: &str) -> Result<String, &'static str> {
    let address = address.trim();
    if address.contains("$(") {
        return Err("refers to other variables, which the agent does not put in");
    }
    let Ok(url) = Url::parse(address) else {
        return Err("is not an address");
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Err("is not an http:// or https:// address");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("holds a password, which the agent does not send; name an address without one in cost.engine.prometheusUrl");
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("has a query or a fragment");
    }
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    if host.is_empty() {
        return Err("is not an address");
    }
    if is_blocked_metadata_host(host)
        || host
            .parse::<IpAddr>()
            .is_ok_and(is_blocked_metadata_or_link_local_ip)
    {
        return Err("points to a blocked link-local or cloud metadata address");
    }
    Ok(address.trim_end_matches('/').to_string())
}

/// Validates a `PROMETHEUS_SERVER_ENDPOINT` discovered from an in-cluster pod's environment:
/// blocks cloud metadata, link-local, loopback, raw IPs, and external hosts, requiring an
/// in-cluster Kubernetes Service DNS name.
pub(super) fn usable_from_pod(
    address: &str,
    engine_namespace: &str,
) -> Result<String, &'static str> {
    let cleaned = usable(address)?;
    let Ok(url) = Url::parse(&cleaned) else {
        return Err("is not an address");
    };
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    if !is_in_cluster_prometheus_host(host, engine_namespace) {
        return Err("is not an in-cluster Kubernetes Service address; set cost.engine.prometheusUrl to use an external Prometheus");
    }
    Ok(cleaned)
}

/// `url` as it may be shown: without a user and a password.
pub(super) fn shown(url: &str) -> String {
    let Ok(mut parsed) = Url::parse(url) else {
        return url.to_string();
    };
    if parsed.username().is_empty() && parsed.password().is_none() {
        return url.to_string();
    }
    let is_changed = parsed.set_username("").and(parsed.set_password(None));
    is_changed.map_or_else(|()| String::new(), |()| parsed.to_string())
}

/// What the containers of one namespace have in their environment.
struct Environment<'a> {
    api: &'a KubernetesApi,
    namespace: &'a str,
    /// The ConfigMaps that were read already.
    maps: BTreeMap<String, Result<Value, String>>,
}

impl Environment<'_> {
    /// What `container` has in the variable `name`, as Kubernetes sets it, and where that comes
    /// from. Nothing when it is not set. An error says why the agent cannot tell.
    async fn variable(
        &mut self,
        container: &Value,
        name: &str,
    ) -> Result<Option<(String, String)>, String> {
        let namespace = self.namespace;
        let called = container["name"].as_str().unwrap_or_default();
        let from = format!("{name} of container {called}");
        // The last entry of a name counts, and it counts more than whole ConfigMaps do.
        let mut entries = container["env"].as_array().into_iter().flatten();
        if let Some(entry) = entries.rfind(|entry| entry["name"] == name) {
            let source = &entry["valueFrom"];
            if source.is_null() {
                let value = entry["value"].as_str().unwrap_or_default().trim();
                return Ok((!value.is_empty()).then(|| (value.to_string(), from)));
            }
            if let Some(secret) = source["secretKeyRef"]["name"].as_str() {
                return Err(format!(
                    "{name} comes from Secret {namespace}/{secret}, which the agent does not read"
                ));
            }
            let source = &source["configMapKeyRef"];
            let (Some(map), Some(key)) = (source["name"].as_str(), source["key"].as_str()) else {
                return Err(format!(
                    "{name} comes from the pod's own fields, which the agent does not read"
                ));
            };
            let origin = format!("ConfigMap {namespace}/{map}");
            return match self.value_of(map, key).await {
                Ok(Some(value)) => Ok(Some((value, format!("{from}, from {origin}")))),
                Ok(None) => Err(format!("{name} comes from {origin}, which has no {key}")),
                Err(error) => Err(format!(
                    "{name} comes from {origin}, which could not be read: {error}"
                )),
            };
        }

        let mut found = Ok(None);
        let mut secrets = Vec::new();
        for source in container["envFrom"].as_array().into_iter().flatten() {
            let prefix = source["prefix"].as_str().unwrap_or_default();
            let Some(key) = name.strip_prefix(prefix) else {
                continue;
            };
            if let Some(secret) = source["secretRef"]["name"].as_str() {
                secrets.push(format!("{namespace}/{secret}"));
            }
            let Some(map) = source["configMapRef"]["name"].as_str() else {
                continue;
            };
            let origin = format!("ConfigMap {namespace}/{map}");
            match self.value_of(map, key).await {
                Ok(None) => {}
                Ok(Some(value)) => found = Ok(Some((value, format!("{from}, from {origin}")))),
                Err(error) => {
                    found = Err(format!("the variables of container {called} come from {origin}, which could not be read: {error}"));
                }
            }
        }
        if found == Ok(None) && !secrets.is_empty() {
            let secrets = secrets.join(", ");
            return Err(format!("the variables of container {called} may come from Secret {secrets}, which the agent does not read"));
        }
        found
    }

    /// What the ConfigMap `map` has under `key`, if it has something.
    async fn value_of(&mut self, map: &str, key: &str) -> Result<Option<String>, String> {
        let known = match self.maps.get(map) {
            Some(known) => known.clone(),
            None => {
                let read = self.config_map(map).await;
                self.maps.insert(map.to_string(), read.clone());
                read
            }
        };
        let value = known?["data"][key]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_string();
        Ok(Some(value).filter(|value| !value.is_empty()))
    }

    /// The ConfigMap `name`, or `null` when there is none.
    async fn config_map(&self, name: &str) -> Result<Value, String> {
        let path = format!("/api/v1/namespaces/{}/configmaps/{name}", self.namespace);
        match answer_to(self.api.get(&path)).await {
            Ok(answer) => serde_json::from_slice(&answer).map_err(|error| error.to_string()),
            Err(error) if error.status == Some(StatusCode::NOT_FOUND) => Ok(Value::Null),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// The pods behind the Service `name`, the ones that run first.
async fn pods_behind(
    api: &KubernetesApi,
    namespace: &str,
    name: &str,
) -> Result<Vec<Value>, String> {
    let fields = format!("metadata.name={name},metadata.namespace={namespace}");
    let services = listed(api, SERVICES, ("fieldSelector", &fields)).await?;
    let is_it = |service: &&Value| {
        let service = &service["metadata"];
        service["name"] == name && service["namespace"] == namespace
    };
    let Some(service) = services.iter().find(is_it) else {
        return Err(format!("there is no Service {namespace}/{name}"));
    };
    let labels = service["spec"]["selector"]
        .as_object()
        .into_iter()
        .flatten();
    let labels: Vec<String> = labels
        .filter_map(|(label, value)| Some(format!("{label}={}", value.as_str()?)))
        .collect();
    if labels.is_empty() {
        return Err(format!("the Service {namespace}/{name} names no pods"));
    }
    let path = format!("/api/v1/namespaces/{namespace}/pods");
    let mut pods = listed(api, &path, ("labelSelector", &labels.join(","))).await?;
    if pods.is_empty() {
        return Err(format!("the Service {namespace}/{name} has no pods"));
    }
    pods.sort_by_key(|pod| {
        (
            pod["status"]["phase"] != "Running",
            name_of(pod).to_string(),
        )
    });
    Ok(pods)
}

fn name_of(entry: &Value) -> &str {
    entry["metadata"]["name"].as_str().unwrap_or_default()
}

/// The addresses at which the pods behind the Service `name` read their Prometheus, the first to
/// try first, and why pods that have one name none that the agent can ask.
pub(super) async fn named_by_pods(
    api: &KubernetesApi,
    namespace: &str,
    name: &str,
) -> (Vec<Place>, Vec<String>) {
    let mut places: Vec<Place> = Vec::new();
    let mut reasons = Vec::new();
    let pods = match pods_behind(api, namespace, name).await {
        Ok(pods) => pods,
        Err(why) => return (places, vec![why]),
    };
    let mut environment = Environment {
        api,
        namespace,
        maps: BTreeMap::new(),
    };
    for pod in &pods {
        let pod_name = format!("{namespace}/{}", name_of(pod));
        for container in pod["spec"]["containers"].as_array().into_iter().flatten() {
            let (address, from) = match environment.variable(container, PROMETHEUS).await {
                Ok(Some(set)) => set,
                Ok(None) => continue,
                Err(why) => {
                    reasons.push(format!("pod {pod_name}: {why}"));
                    continue;
                }
            };
            let url = match usable_from_pod(&address, namespace) {
                Ok(url) => url,
                Err(why) => {
                    reasons.push(format!("pod {pod_name}: {PROMETHEUS} {why}"));
                    continue;
                }
            };
            // A Deployment has several pods with one address.
            if places.iter().any(|place| place.url == url) {
                continue;
            }
            let cluster = environment.variable(container, CLUSTER).await;
            let label = environment.variable(container, CLUSTER_LABEL).await;
            let value = |set: Result<Option<(String, String)>, String>| Some(set.ok()??.0);
            places.push(Place {
                url,
                found_in: format!("{from} of pod {pod_name}"),
                cluster_label: value(label).filter(|label| is_label(label)),
                cluster: value(cluster),
            });
        }
    }
    if places.is_empty() && reasons.is_empty() {
        reasons.push(format!(
            "the pods of {namespace}/{name} set no {PROMETHEUS}"
        ));
    }
    (places, reasons)
}

/// Whether `name` may be the name of a label in Prometheus.
fn is_label(name: &str) -> bool {
    let is_inner = |c: char| c.is_ascii_alphanumeric() || c == '_';
    !name.is_empty()
        && name.chars().all(is_inner)
        && !name.starts_with(|c: char| c.is_ascii_digit())
}

/// The Prometheus that a Kubecost 2 in `namespace` brought along, by its Service.
pub(super) async fn beside_kubecost(
    api: &KubernetesApi,
    namespace: &str,
) -> Result<Vec<Place>, String> {
    let mut addresses = BTreeMap::new();
    for labels in PROMETHEUS_OF_KUBECOST {
        addresses.extend(addresses_in(api, namespace, labels).await?);
    }
    let places = addresses.into_iter().map(|(name, url)| Place {
        url,
        found_in: format!("the Service {namespace}/{name}"),
        ..Place::default()
    });
    Ok(places.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_with_a_password_is_neither_asked_nor_shown() {
        let with_password = "https://reader:s3cret@prometheus.example.com/prom/";
        for (address, expected) in [
            (
                " http://prometheus.example.com:9090/ ",
                Ok("http://prometheus.example.com:9090"),
            ),
            ("https://example.com/prom", Ok("https://example.com/prom")),
            (with_password, Err("holds a password")),
            ("http://$(HOST):9090", Err("refers to other variables")),
            ("prometheus:9090", Err("is not an http")),
            ("prometheus", Err("is not an address")),
            ("http://prometheus.example.com?a=b", Err("has a query")),
        ] {
            let read = usable(address);
            let is_expected = match (&read, expected) {
                (Ok(url), Ok(expected)) => url == expected,
                (Err(why), Err(start)) => why.starts_with(start),
                _ => false,
            };
            assert!(is_expected, "{address}: {read:?}");
        }
        assert_eq!(shown(with_password), "https://prometheus.example.com/prom/");
        assert_eq!(shown("http://prometheus:9090"), "http://prometheus:9090");
    }

    #[test]
    fn prometheus_label_names_reject_empty_leading_digits_and_punctuation() {
        assert!(is_label("cluster"));
        assert!(is_label("_cluster_id_1"));
        assert!(!is_label(""));
        assert!(!is_label("1cluster"));
        assert!(!is_label("cluster-name"));
        assert!(!is_label("cluster.name"));
    }

    #[test]
    fn pod_discovered_prometheus_blocks_imds_loopback_raw_ips_and_external_hosts() {
        for allowed in [
            "http://prometheus-server.prometheus-system.svc.cluster.local:80",
            "http://prometheus.monitoring.svc:9090/",
            "http://kubecost-prometheus-server.kubecost",
        ] {
            assert!(
                usable_from_pod(allowed, "kubecost").is_ok(),
                "expected allowed: {allowed}"
            );
        }
        for blocked in [
            "http://169.254.169.254/latest/meta-data/",
            "http://[fd00:ec2::254]/latest/meta-data/",
            "http://[fe80::1]:9090",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://127.0.0.1:10250",
            "http://[::1]:9090",
            "http://localhost:9090",
            "http://10.0.0.5:9090",
            "https://attacker.example.com",
            "http://attacker.com",
        ] {
            assert!(
                usable_from_pod(blocked, "kubecost").is_err(),
                "expected blocked: {blocked}"
            );
        }
        // Even operator-configured `usable()` rejects cloud metadata / link-local.
        for blocked in [
            "http://169.254.169.254/latest/meta-data/",
            "http://[fd00:ec2::254]",
            "http://metadata.google.internal",
        ] {
            assert!(
                usable(blocked).is_err(),
                "expected usable() to block {blocked}"
            );
        }
    }
}
