//! The Prometheus that a cost engine reads, as the engine's own pods are told in their environment.

use super::engines::{listed, SERVICES};
use super::services::ports_of;
use crate::k8s_logs::api::{answer_to, KubernetesApi};
use reqwest::StatusCode;
use serde_json::Value;
use std::collections::BTreeMap;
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
        Err("is not an http:// or https:// address")
    } else if !url.username().is_empty() || url.password().is_some() {
        Err("holds a password, which the agent does not send; name an address without one in cost.engine.prometheusUrl")
    } else if url.query().is_some() || url.fragment().is_some() {
        Err("has a query or a fragment")
    } else {
        Ok(address.trim_end_matches('/').to_string())
    }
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
            let url = match usable(&address) {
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
    let path = format!("/api/v1/namespaces/{namespace}/services");
    let mut places = BTreeMap::new();
    for labels in PROMETHEUS_OF_KUBECOST {
        for service in listed(api, &path, ("labelSelector", labels)).await? {
            let name = name_of(&service);
            let ports = ports_of(&service);
            let named = ports.iter().find(|(name, _)| name == "http");
            if let Some((_, port)) = named.or(ports.first()) {
                let place = Place {
                    url: format!("http://{name}.{namespace}.svc:{port}"),
                    found_in: format!("the Service {namespace}/{name}"),
                    ..Place::default()
                };
                places.insert(name.to_string(), place);
            }
        }
    }
    Ok(places.into_values().collect())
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
}
