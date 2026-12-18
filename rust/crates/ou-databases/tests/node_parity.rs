//! The crate beside what Node's own code answered for the same inputs:
//! `tests/fixtures/node_databases.json` was written by `Common/Types/DatabaseServer` of the
//! Node server (`9d77202ce4e`): `DatabaseSystem.ts`, `DatabaseEndpoint.ts` and
//! `DatabaseTelemetryResolver.ts`.

use ou_databases::endpoint::{
    canonicalize, cluster_host, identifier, is_cluster_scoped, is_ephemeral_caller,
    is_host_relative, is_ip_literal, is_kubernetes_service_dns, is_link_local_ip, is_loopback,
    is_private_ip, kubernetes_aliases, parse_endpoint, parse_host_and_port, server_display_name,
    workload_identifier, Address, CallerContext, DatabaseEndpoint, KubernetesNames, Named, Purpose,
    Scope, Workload,
};
use ou_databases::resolver::{call_target, resolve_resource};
use ou_databases::system::{
    default_port, display_name, family_of, is_auto_creatable, is_known, is_same_family,
    more_specific, normalize, of_receiver_scope, refine_from_version,
};
use ou_databases::text::Attributes;
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &str = include_str!("fixtures/node_databases.json");

/// One section of what Node answered.
fn section(name: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let node: Value = serde_json::from_str(NODE)?;
    let cases = node[name].as_array().cloned().unwrap_or_default();
    if cases.is_empty() {
        return Err(format!("the fixture has no {name}").into());
    }
    Ok(cases)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn optional_text(value: &Value) -> Option<&str> {
    value.as_str()
}

/// An attribute's text as the resolvers read it: a number as JavaScript prints it.
fn attribute_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

fn attributes(value: &Value) -> Attributes {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), attribute_text(value)?)))
        .collect()
}

fn caller(value: &Value) -> CallerContext {
    CallerContext {
        kubernetes_namespace: optional_text(&value["kubernetesNamespace"]).map(str::to_string),
        kubernetes_cluster_name: optional_text(&value["kubernetesClusterName"]).map(str::to_string),
        host_name: optional_text(&value["hostName"]).map(str::to_string),
        is_ephemeral: value["isEphemeral"].as_bool().unwrap_or(false),
        runs_in_kubernetes: value["runsInKubernetes"].as_bool().unwrap_or(false),
    }
}

fn callers() -> Result<Vec<CallerContext>, Box<dyn std::error::Error>> {
    Ok(section("callers")?.iter().map(caller).collect())
}

fn caller_at(callers: &[CallerContext], index: &Value) -> Result<CallerContext, String> {
    index
        .as_u64()
        .and_then(|index| callers.get(usize::try_from(index).ok()?))
        .cloned()
        .ok_or_else(|| format!("no caller {index}"))
}

fn scope_word(scope: Scope) -> &'static str {
    match scope {
        Scope::Global => "global",
        Scope::Local => "local",
    }
}

/// An endpoint as Node's object holds it: the cluster only when there is one.
fn endpoint_json(endpoint: &DatabaseEndpoint) -> Value {
    let mut made = json!({ "host": endpoint.host, "port": endpoint.port });
    if let Some(cluster) = &endpoint.kubernetes_cluster_name {
        made["kubernetesClusterName"] = json!(cluster);
    }
    made
}

#[test]
fn every_engine_is_named_numbered_and_grouped_as_node_did() -> TestResult {
    for case in section("systems")? {
        let raw = text(&case[0]);
        let made = json!({
            "normalized": normalize(raw),
            "known": is_known(raw),
            "family": family_of(raw),
            "displayName": display_name(raw),
            "port": default_port(raw),
            "autoCreatable": is_auto_creatable(raw),
        });
        assert_eq!(made, case[1], "{case}");
    }
    Ok(())
}

#[test]
fn a_version_tells_the_engine_of_a_family_as_node_did() -> TestResult {
    for case in section("versions")? {
        let made = refine_from_version(text(&case[0]), text(&case[1]));
        assert_eq!(json!(made), case[2], "{case}");
    }
    Ok(())
}

#[test]
fn a_receiver_s_scope_names_its_engine_as_node_did() -> TestResult {
    for case in section("scopes")? {
        assert_eq!(json!(of_receiver_scope(text(&case[0]))), case[1], "{case}");
    }
    Ok(())
}

#[test]
fn the_more_specific_engine_of_two_is_node_s() -> TestResult {
    for case in section("pairs")? {
        let (current, observed) = (text(&case[0]), text(&case[1]));
        assert_eq!(json!(more_specific(current, observed)), case[2], "{case}");
        assert_eq!(json!(is_same_family(current, observed)), case[3], "{case}");
    }
    Ok(())
}

#[test]
fn an_address_is_the_endpoint_node_made_of_it_for_each_caller_and_purpose() -> TestResult {
    let callers = callers()?;
    let cases = section("canonical")?;
    assert!(cases.len() > 1000);
    for case in &cases {
        let system = text(&case[3]);
        let purpose = match text(&case[2]) {
            "collector" => Purpose::Collector,
            _ => Purpose::ClientCall,
        };
        let address = Address {
            system,
            address: text(&case[0]),
            port: None,
            instance: None,
        };
        let made = canonicalize(&address, &caller_at(&callers, &case[1])?, purpose).map_or(
            Value::Null,
            |endpoint| {
                let mut made = endpoint_json(&endpoint);
                made["formatted"] = json!(endpoint.format());
                made["scope"] = json!(scope_word(endpoint.scope()));
                made["clientSocket"] = json!(endpoint.is_client_socket(system));
                made["identifier"] = json!(identifier(system, &endpoint));
                made["displayName"] =
                    json!(server_display_name(system, Named::Endpoint(&endpoint)));
                made
            },
        );
        assert_eq!(made, case[4], "{case}");
    }
    Ok(())
}

#[test]
fn a_port_and_an_instance_beside_an_address_count_as_node_counted_them() -> TestResult {
    for case in section("withPorts")? {
        let system = text(&case[3]);
        let address = Address {
            system,
            address: text(&case[0]),
            port: optional_text(&case[1]),
            instance: optional_text(&case[2]),
        };
        let made = canonicalize(&address, &CallerContext::default(), Purpose::ClientCall).map_or(
            Value::Null,
            |endpoint| {
                json!({
                    "host": endpoint.host,
                    "port": endpoint.port,
                    "formatted": endpoint.format(),
                    "clientSocket": endpoint.is_client_socket(system),
                })
            },
        );
        assert_eq!(made, case[4], "{case}");
    }
    Ok(())
}

#[test]
fn a_host_is_read_as_node_read_it() -> TestResult {
    for case in section("hosts")? {
        let host = text(&case[0]);
        let parsed = parse_host_and_port(host).map_or(Value::Null, |parsed| {
            let mut made = json!({ "host": parsed.host, "port": parsed.port });
            if let Some(instance) = parsed.instance {
                made["instance"] = json!(instance);
            }
            made
        });
        let made = json!({
            "ip": is_ip_literal(host),
            "loopback": is_loopback(host),
            "relative": is_host_relative(host),
            "privateIp": is_private_ip(host),
            "linkLocal": is_link_local_ip(host),
            "clusterScoped": is_cluster_scoped(host),
            "service": is_kubernetes_service_dns(host),
            "cluster": cluster_host(host),
            "parsed": parsed,
        });
        assert_eq!(made, case[1], "{case}");
    }
    Ok(())
}

#[test]
fn an_address_somebody_wrote_is_the_endpoint_node_stored() -> TestResult {
    for case in section("written")? {
        let made = parse_endpoint(
            text(&case[0]),
            "postgresql",
            optional_text(&case[1]),
            optional_text(&case[2]),
        )
        .map(|endpoint| endpoint.format());
        assert_eq!(json!(made), case[3], "{case}");
    }
    Ok(())
}

#[test]
fn a_cluster_s_database_is_called_by_the_aliases_node_listed() -> TestResult {
    for case in section("aliases")? {
        let names = &case[0];
        let strings = |value: &Value| -> Vec<String> {
            value
                .as_array()
                .into_iter()
                .flatten()
                .map(|name| text(name).to_string())
                .collect()
        };
        let kubernetes = KubernetesNames {
            namespace: text(&names["namespace"]).to_string(),
            cluster_name: text(&names["clusterName"]).to_string(),
            service_names: strings(&names["serviceNames"]),
            pod_service_names: names["podServiceNames"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|pod| {
                    (
                        text(&pod["podName"]).to_string(),
                        text(&pod["serviceName"]).to_string(),
                    )
                })
                .collect(),
            // A port past 65535 is no port: Node left it out as it leaves out 0.
            ports: names["ports"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|port| u16::try_from(port.as_u64()?).ok())
                .collect(),
            include_unqualified: names["includeUnqualified"].as_bool().unwrap_or(false),
        };
        let made = kubernetes_aliases(text(&names["system"]), &kubernetes);
        assert_eq!(json!(made), case[1], "{case}");
    }
    Ok(())
}

#[test]
fn a_workload_s_database_is_found_and_named_as_node_did() -> TestResult {
    for case in section("workloads")? {
        let workload = &case[0];
        let system = text(&workload["system"]);
        let made = workload_identifier(
            system,
            &Workload {
                platform: text(&workload["platform"]),
                parent_name: text(&workload["parentName"]),
                namespace: optional_text(&workload["namespace"]),
                workload_kind: optional_text(&workload["workloadKind"]),
                workload_name: text(&workload["workloadName"]),
            },
        );
        assert_eq!(json!(made), case[1], "{case}");
        let name = server_display_name(
            system,
            Named::Workload {
                name: text(&workload["workloadName"]),
                namespace: optional_text(&workload["namespace"]),
            },
        );
        assert_eq!(json!(name), case[2], "{case}");
    }
    Ok(())
}

#[test]
fn a_collector_s_resource_is_of_the_database_node_said() -> TestResult {
    for case in section("resolved")? {
        let made = resolve_resource(&attributes(&case[0]), optional_text(&case[1])).map_or(
            Value::Null,
            |database| {
                json!({
                    "system": database.system,
                    "endpoint": database.endpoint.as_ref().map(endpoint_json),
                    "linkedDatabaseServerId": database.linked_server_id,
                    "displayName": database.display_name,
                    "version": database.version,
                    "endpointIsStable": database.is_endpoint_stable,
                    "allowCreate": database.allow_create,
                })
            },
        );
        assert_eq!(made, case[2], "{case}");
    }
    Ok(())
}

#[test]
fn a_client_s_call_reaches_the_database_node_said() -> TestResult {
    let callers = callers()?;
    for case in section("calls")? {
        let attributes = attributes(&case[0]);
        let attribute = |key: &str| attributes.get(key).cloned();
        let made = call_target(&attribute, &caller_at(&callers, &case[1])?).map_or(
            Value::Null,
            |target| {
                json!({
                    "system": target.system,
                    "endpoint": endpoint_json(&target.endpoint),
                    "scope": scope_word(target.scope),
                })
            },
        );
        assert_eq!(made, case[2], "{case}");
    }
    Ok(())
}

#[test]
fn a_caller_that_runs_somewhere_new_each_time_is_told_as_node_told_it() -> TestResult {
    for case in section("ephemeral")? {
        let made = is_ephemeral_caller(&attributes(&case[0]));
        assert_eq!(json!(made), case[1], "{case}");
    }
    Ok(())
}
