//! Finds the Kubecost or OpenCost that a cluster runs, by the Services that its chart or its
//! manifest creates.

use serde_json::Value;
use url::Url;

/// A cost engine that the agent reads. Where a cluster runs both, a Kubecost comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum EngineKind {
    Kubecost,
    OpenCost,
}

impl EngineKind {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Kubecost => "Kubecost",
            Self::OpenCost => "OpenCost",
        }
    }
}

/// The Service behind which an engine answers about costs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct EngineService {
    pub(super) kind: EngineKind,
    pub(super) namespace: String,
    pub(super) name: String,
    pub(super) url: String,
}

/// What the Kubernetes API is asked for: together, every Service that may belong to an engine.
pub(super) const ENGINE_SERVICE_QUERIES: [(&str, &str); 3] = [
    (
        "labelSelector",
        "app.kubernetes.io/name in (opencost,cost-analyzer,kubecost)",
    ),
    ("labelSelector", "app in (opencost,cost-analyzer,kubecost)"),
    ("fieldSelector", "metadata.name=opencost"),
];

const APP_LABELS: [&str; 2] = ["app", "app.kubernetes.io/name"];

/// The engine that `service` belongs to, if it is one's.
pub(super) fn engine_kind_of(service: &Value) -> Option<EngineKind> {
    let names = |at: &str| APP_LABELS.map(|label| text(service, at, label).to_ascii_lowercase());
    let labels = names("/metadata/labels");
    if labels
        .iter()
        .any(|app| app == "cost-analyzer" || app == "kubecost")
    {
        return Some(EngineKind::Kubecost);
    }
    // OpenCost's own manifest gives its Service no labels.
    let is_opencost = text(service, "/metadata", "name") == "opencost"
        || labels
            .iter()
            .chain(&names("/spec/selector"))
            .any(|app| app == "opencost");
    is_opencost.then_some(EngineKind::OpenCost)
}

/// Where the engine behind `service` answers, if it is an engine's and the one that does: not
/// Kubecost's aggregator, an engine's web page or a database beside it. OneUptime's own OpenCost
/// is none that the cluster ran already.
pub(super) fn engine_service(service: &Value) -> Option<EngineService> {
    let kind = engine_kind_of(service)?;
    let name = text(service, "/metadata", "name");
    let namespace = text(service, "/metadata", "namespace");
    let part_of = text(service, "/metadata/labels", "app.kubernetes.io/part-of");
    if !is_dns_label(name) || !is_dns_label(namespace) || part_of.eq_ignore_ascii_case("oneuptime")
    {
        return None;
    }
    let ports = ports_of(service);
    let port = match kind {
        // What it calls its front, with the page and the API behind it.
        EngineKind::Kubecost => ports.iter().find(|(name, _)| name == "tcp-frontend"),
        // Its API, not its page.
        EngineKind::OpenCost => ports.iter().find(|(_, port)| *port == 9003).or_else(|| {
            ports
                .iter()
                .find(|(name, _)| name == "http" || name == "opencost")
        }),
    };
    let (_, port) = port?;
    Some(EngineService {
        kind,
        namespace: namespace.to_string(),
        name: name.to_string(),
        url: format!("http://{name}.{namespace}.svc:{port}"),
    })
}

/// The ports of `service` with their names.
pub(super) fn ports_of(service: &Value) -> Vec<(String, u16)> {
    let ports = service.pointer("/spec/ports").and_then(Value::as_array);
    let ports = ports.into_iter().flatten().filter_map(|port| {
        let number = u16::try_from(port.get("port")?.as_u64()?).ok()?;
        let name = port.get("name").and_then(Value::as_str);
        let name = name.unwrap_or_default().to_ascii_lowercase();
        (number > 0).then_some((name, number))
    });
    ports.collect()
}

/// Well-known cluster/cost/monitoring namespaces allowed during automatic cost-engine
/// discovery so an unprivileged tenant namespace cannot hijack cost-engine selection.
pub(super) const TRUSTED_COST_ENGINE_NAMESPACES: [&str; 10] = [
    "kubecost",
    "opencost",
    "kube-system",
    "monitoring",
    "observability",
    "finops",
    "cost",
    "costs",
    "oneuptime",
    "oneuptime-agent",
];

/// Whether auto-discovery may trust a cost engine Service in `namespace`.
pub(super) fn is_trusted_engine_namespace(
    namespace: &str,
    bundled_namespace: Option<&str>,
) -> bool {
    TRUSTED_COST_ENGINE_NAMESPACES.contains(&namespace)
        || bundled_namespace.is_some_and(|bundled| bundled == namespace)
}

/// The namespace and the name of the Service that `url` leads to, if it names one.
pub(super) fn service_of_url(url: &str) -> Option<(String, String)> {
    let url = Url::parse(url.trim()).ok()?;
    let host = url.domain()?.trim_end_matches('.').to_ascii_lowercase();
    let parts: Vec<&str> = host.split('.').collect();
    let (name, namespace) = match parts[..] {
        [name, namespace] | [name, namespace, "svc", ..] => (name, namespace),
        _ => return None,
    };
    (is_dns_label(name) && is_dns_label(namespace))
        .then(|| (namespace.to_string(), name.to_string()))
}

/// The text that `service` has under `key` of what is at the pointer `at`.
fn text<'a>(service: &'a Value, at: &str, key: &str) -> &'a str {
    service
        .pointer(at)
        .and_then(|below| below.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
}

/// Whether `name` may stand in a host's name as that of a Service or a namespace.
fn is_dns_label(name: &str) -> bool {
    let is_inner = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    !name.is_empty()
        && name.len() <= 63
        && name.chars().all(is_inner)
        && !name.starts_with('-')
        && !name.ends_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Everything the engines' own charts and OpenCost's manifest create, as rendered by helm.
    #[test]
    fn one_service_of_each_engines_own_is_read() -> Result<(), Box<dyn std::error::Error>> {
        let sets: Vec<Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/cost_engine_services.json"
        ))?;
        assert_eq!(sets.len(), 4);
        for set in &sets {
            let services = set["services"].as_array().ok_or("no Services")?;
            let read: Vec<(&str, String)> = services
                .iter()
                .filter_map(engine_service)
                .map(|service| (service.kind.name(), service.url))
                .collect();
            let engine = set["engine"].as_str().ok_or("no engine")?;
            let url = set["url"].as_str().ok_or("no address")?;
            assert_eq!(read, [(engine, url.to_string())], "{}", set["of"]);
        }
        Ok(())
    }

    fn opencost(name: &str, labels: Value, ports: Value) -> Value {
        json!({
            "metadata": { "name": name, "namespace": "costs", "labels": labels },
            "spec": { "ports": ports }
        })
    }

    #[test]
    fn an_opencost_with_ports_of_its_own_is_read_at_its_api() {
        let labels = json!({ "app": "OpenCost" });
        for (ports, port) in [
            (
                json!([{ "name": "http-ui", "port": 9090 }, { "port": 9003 }]),
                Some(9003),
            ),
            (
                json!([{ "name": "http-ui", "port": 80 }, { "name": "HTTP", "port": 8080 }]),
                Some(8080),
            ),
            (json!([{ "name": "http-ui", "port": 9090 }]), None),
            (
                json!([{ "name": "http", "port": 0 }, { "name": "http", "port": 70000 }]),
                None,
            ),
            (Value::Null, None),
        ] {
            let read = engine_service(&opencost("prices", labels.clone(), ports.clone()));
            let url = port.map(|port| format!("http://prices.costs.svc:{port}"));
            assert_eq!(read.map(|service| service.url), url, "{ports}");
        }
    }

    #[test]
    fn what_is_no_engine_of_the_clusters_own_is_not_read() {
        let api = json!([{ "name": "http", "port": 9003 }]);
        for (name, labels) in [
            (
                "release-opencost",
                json!({ "app": "opencost", "app.kubernetes.io/part-of": "oneuptime" }),
            ),
            ("opencost/../evil", json!({ "app": "opencost" })),
            ("grafana", json!({ "app": "grafana" })),
            ("opencost-exporter", Value::Null),
        ] {
            assert_eq!(
                engine_service(&opencost(name, labels, api.clone())),
                None,
                "{name}"
            );
        }
    }

    #[test]
    fn an_address_names_a_service_or_none() {
        for (url, service) in [
            ("http://opencost.costs:9003", Some(("costs", "opencost"))),
            (
                "http://OpenCost.costs.svc.cluster.local.:9003/x",
                Some(("costs", "opencost")),
            ),
            ("http://opencost:9003", None),
            ("http://opencost.example.com", None),
            ("http://10.96.0.10:9003", None),
            ("http://[fd00::1]:9003", None),
            ("auto", None),
        ] {
            let named = service_of_url(url);
            let named = named
                .as_ref()
                .map(|(space, name)| (space.as_str(), name.as_str()));
            assert_eq!(named, service, "{url}");
        }
    }
}
