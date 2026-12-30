//! The address of a database a person adds: the endpoint its telemetry finds it by, or what
//! to enter instead (`parseManualDatabaseEndpoint`).

use super::endpoint::{
    interpret, is_cluster_scoped, valid_port, Beside, DatabaseEndpoint, Problem,
};
use super::text::{canonical, first_units, trim};
use serde_json::Value;

const MAX_ECHOED_VALUE_LENGTH: usize = 100;
const CLUSTER_QUALIFIER_EXAMPLE: &str = "pg.shop.svc.cluster.local:5432@prod-eu";

/// What a person typed, and what is known of the database beside it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Typed<'a> {
    /// The address: `host`, `host:port`, `host:port@cluster` or a URL.
    pub address: Option<&'a Value>,
    /// The port in a field of its own. It takes the place of the address's.
    pub port: Option<&'a Value>,
    /// The database's engine, for the port of an address without one.
    pub system: &'a str,
    /// The Kubernetes cluster its row names.
    pub kubernetes_cluster_name: Option<&'a str>,
    /// The namespace its row names.
    pub kubernetes_namespace: Option<&'a str>,
}

impl Typed<'_> {
    /// The endpoint the address means, or why it means none, in words for whoever typed it.
    pub fn endpoint(&self) -> Result<DatabaseEndpoint, String> {
        let typed = trim(self.address.and_then(Value::as_str).unwrap_or(""));
        let port = match self.port {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if trim(text).is_empty() => None,
            Some(value) => Some(port_of(value).ok_or_else(|| {
                "Server port must be a whole number between 1 and 65535.".to_string()
            })?),
        };
        let beside = Beside {
            system: self.system,
            port,
            kubernetes_cluster_name: self.kubernetes_cluster_name,
            kubernetes_namespace: self.kubernetes_namespace,
            is_strict_about_port: port.is_none(),
        };
        interpret(typed, &beside).map_err(|problem| refusal(typed, &problem))
    }
}

/// `toValidPort`.
fn port_of(value: &Value) -> Option<u16> {
    match value {
        Value::String(text) => valid_port(text),
        // As the text of a whole number: `5432.0` is JavaScript's 5432.
        Value::Number(number) => number
            .as_f64()
            .filter(|port| port.fract() == 0.0)
            .and_then(|port| valid_port(&port.to_string())),
        _ => None,
    }
}

fn echo(value: &str) -> String {
    let kept = first_units(value, MAX_ECHOED_VALUE_LENGTH);
    if kept.len() < value.len() {
        return format!("{kept}…");
    }
    value.to_string()
}

fn refusal(typed: &str, problem: &Problem) -> String {
    match problem {
        Problem::Empty => "Server address is required. Enter the host name or IP address applications use to reach this database, for example orders-db.example.com:5432.".to_string(),
        Problem::UserInfo { user } => format!(
            "\"{}\" looks like user@host. Remove \"{}@\": the database user does not belong in an endpoint. \"@\" is only used after an address that resolves inside one Kubernetes cluster, to name that cluster, for example {CLUSTER_QUALIFIER_EXAMPLE}.",
            echo(typed),
            echo(user)
        ),
        Problem::ClusterWithoutNamespace { host, cluster } => format!(
            "\"{host}\" is a single-label name, which only means one Service once its namespace is known. Enter it with the namespace, for example {host}.<namespace>@{}.",
            echo(cluster),
            host = echo(host)
        ),
        Problem::ClusterNotNeeded { host, cluster } => format!(
            "\"{}\" resolves the same way everywhere, so it cannot take a Kubernetes cluster qualifier. Remove \"@{}\". A cluster is only named for an address that resolves inside one cluster or private network: a cluster-local name such as pg.shop.svc.cluster.local, a <service>.<namespace> short name, a .internal or .local name, or a private IP address.",
            echo(host),
            echo(cluster)
        ),
        Problem::Loopback => format!(
            "\"{}\" is a loopback or host-local address, such as localhost or host.docker.internal. Every application reaches its own, so it cannot identify one database. Enter the host name or IP address the database is reached at from other machines.",
            echo(typed)
        ),
        Problem::PortOutOfRange => format!(
            "\"{}\" has a port outside 1-65535. Enter a port between 1 and 65535.",
            echo(typed)
        ),
        Problem::Invalid => format!(
            "\"{}\" is not a valid host[:port] endpoint. Enter a host name or IP address with an optional port, for example orders-db.example.com:5432. A SQL Server named instance is written host\\instance, and an address that resolves inside one Kubernetes cluster can name that cluster: {CLUSTER_QUALIFIER_EXAMPLE}.",
            echo(typed)
        ),
    }
}

/// What to say of an endpoint that means something inside one cluster and names none
/// (`clusterQualifierHint`), with the project's clusters as examples. None for any other.
pub fn cluster_qualifier_hint(
    endpoint: &DatabaseEndpoint,
    cluster_names: &[String],
) -> Option<String> {
    if endpoint.kubernetes_cluster_name.is_some() || !is_cluster_scoped(&endpoint.host) {
        return None;
    }
    let formatted = endpoint.format();
    let mut clusters: Vec<String> = Vec::new();
    for name in cluster_names.iter().map(|name| canonical(name)) {
        if !name.is_empty() && !clusters.contains(&name) {
            clusters.push(name);
        }
    }
    let example = clusters.first().map_or_else(String::new, |first| {
        format!(
            ", for example {formatted}@{first} (this project's clusters: {})",
            clusters.join(", ")
        )
    });
    Some(format!(
        "{formatted} only resolves inside one Kubernetes cluster or private network. Applications that report their cluster (k8s.cluster.name) are matched to {formatted}@<cluster name> instead, so name the cluster the way they report it{example}."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoint::parse_endpoint;
    use serde_json::json;

    fn typed(address: &Value, port: &Value, system: &str) -> Result<DatabaseEndpoint, String> {
        Typed {
            address: Some(address),
            port: Some(port),
            system,
            ..Typed::default()
        }
        .endpoint()
    }

    fn refused(address: &str) -> String {
        typed(&json!(address), &Value::Null, "postgresql")
            .err()
            .unwrap_or_default()
    }

    // Node's own cases (`DatabaseEndpoint.test.ts`, "parseManualDatabaseEndpoint").
    #[test]
    fn a_typed_address_is_the_one_a_stored_address_is() {
        for address in [
            "Orders-DB.example.com",
            "orders-db.example.com:6543",
            "10.0.0.5@prod",
            "postgres.data@staging",
            "pg.shop.svc.cluster.local:5432@prod",
            "[fd00::5]:5432",
            "postgres://app@db.example.com:5432/orders",
        ] {
            let read = typed(&json!(address), &Value::Null, "postgresql");
            assert!(read.is_ok(), "{address}: {read:?}");
            assert_eq!(read.ok(), parse_endpoint(address, "postgresql", None, None));
        }
    }

    #[test]
    fn an_address_of_no_database_is_refused_with_what_to_enter() {
        for (address, refusal) in [
            ("admin@10.0.0.5:5432", "\"admin@10.0.0.5:5432\" looks like user@host. Remove \"admin@\": "),
            ("john.doe@db.example.com", "\"john.doe@db.example.com\" looks like user@host. Remove \"john.doe@\": "),
            ("@db.example.com", "\"@db.example.com\" is not a valid host[:port] endpoint. "),
            ("db.example.com:5432@prod", "\"db.example.com\" resolves the same way everywhere, so it cannot take a Kubernetes cluster qualifier. Remove \"@prod\". "),
            ("pg@prod", "\"pg\" is a single-label name, which only means one Service once its namespace is known. Enter it with the namespace, for example pg.<namespace>@prod."),
            ("localhost:5432", "\"localhost:5432\" is a loopback or host-local address, "),
            ("host.minikube.internal", "\"host.minikube.internal\" is a loopback or host-local address, "),
            ("[REDACTED]", "\"[REDACTED]\" is not a valid host[:port] endpoint. "),
            ("   ", "Server address is required. "),
            ("db.example.com:70000", "\"db.example.com:70000\" has a port outside 1-65535. "),
        ] {
            assert!(refused(address).starts_with(refusal), "{}", refused(address));
        }
        let long = refused(&format!("{}!", "a".repeat(300)));
        assert!(
            long.starts_with(&format!("\"{}…\"", "a".repeat(100))),
            "{long}"
        );
    }

    #[test]
    fn the_port_in_its_own_field_takes_the_place_of_the_addresss() {
        let is = |host: &str, port: u16| {
            Ok(DatabaseEndpoint {
                host: host.to_string(),
                port: Some(port),
                kubernetes_cluster_name: None,
            })
        };
        let wrong_port = "Server port must be a whole number between 1 and 65535.";
        for (address, port, expected) in [
            (
                "db.example.com:70000",
                json!(6543),
                is("db.example.com", 6543),
            ),
            (
                "db.example.com:5432",
                json!("6543"),
                is("db.example.com", 6543),
            ),
            ("db.example.com", json!(""), is("db.example.com", 5432)),
            ("db.example.com", json!(0), Err(wrong_port.to_string())),
            ("db.example.com", json!(70_000), Err(wrong_port.to_string())),
            ("db.example.com", json!("abc"), Err(wrong_port.to_string())),
            ("db.example.com", json!(5432.5), Err(wrong_port.to_string())),
        ] {
            assert_eq!(
                typed(&json!(address), &port, "postgresql"),
                expected,
                "{port}"
            );
        }
        // A port names a SQL Server instance, which is dropped then.
        let instance = json!("sql1.corp\\INST01");
        let server = "microsoft.sql_server";
        assert_eq!(
            typed(&instance, &json!(1434), server),
            is("sql1.corp", 1434)
        );
        let named = typed(&instance, &Value::Null, server);
        assert_eq!(
            named.map(|endpoint| endpoint.format()),
            Ok("sql1.corp\\inst01".to_string())
        );
    }

    #[test]
    fn an_address_of_one_cluster_says_how_to_name_it() {
        let hint = |address: &str, clusters: &[&str]| {
            let endpoint = typed(&json!(address), &Value::Null, "postgresql").ok()?;
            let clusters: Vec<String> = clusters.iter().map(ToString::to_string).collect();
            cluster_qualifier_hint(&endpoint, &clusters)
        };
        let named = hint(
            "postgres.data.svc.cluster.local",
            &["Staging", "prod", "", "staging"],
        )
        .unwrap_or_default();
        assert!(
            named.ends_with("for example postgres.data.svc.cluster.local:5432@staging (this project's clusters: staging, prod)."),
            "{named}"
        );
        let bare = hint("10.0.0.5", &[]).unwrap_or_default();
        assert!(bare.contains("10.0.0.5:5432@<cluster name>"), "{bare}");
        assert_eq!(hint("db.example.com", &[]), None);
        assert_eq!(hint("10.0.0.5@prod", &[]), None);
    }
}
