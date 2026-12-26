//! What the agent sees of its cluster (`probePosture`): whether the API and the token work and
//! which version answers (`/version`), and how many nodes are online (`/cluster/status`).

use super::connection::{PveConnection, PveNode, PVE_HOST_ENV, PVE_PORT_ENV};
use super::run::{trust_of, PveEnvelope, PveRuntime};
use super::{redact_text, words, PveCall};
use crate::direct_http::{FailureKind, Trust};
use crate::posture::RawProbe;
use crate::resource_ai::ResourceAiConfig;
use crate::xcp_ng_ai::json::shorten;
use ou_config::js_json::JsValue;
use ou_config::EnvSource;
use ou_resource_policy::proxmox::{ProxmoxApiMethod, ProxmoxApiRequest, PVESH_PROGRAM};
use serde_json::{json, Value};
use std::time::Duration;

/// How long each of the look's two calls may take, so that it ends with a reason of its own
/// before the agent gives it up.
pub(super) const LOOK_CALL_LIMIT: Duration = Duration::from_secs(6);

type Details = Vec<(String, Value)>;

/// The look at the cluster these settings name.
pub(crate) async fn probe_posture(config: &ResourceAiConfig, env: &EnvSource) -> RawProbe {
    look(env, &PveRuntime::real(config)).await
}

fn unreachable(reason: String, details: Details) -> RawProbe {
    RawProbe {
        reach_error: Some(reason),
        details,
        ..RawProbe::default()
    }
}

fn read_of(path: &str) -> ProxmoxApiRequest {
    ProxmoxApiRequest {
        method: ProxmoxApiMethod::Get,
        path: path.to_string(),
        params: Vec::new(),
        output_format: None,
    }
}

/// What the look says of the settings, of the node the agent talks to (`endpoint`) and of those
/// it could not reach. Never the token's secret.
fn details_of(connection: &PveConnection, endpoint: String, unreached: &[String]) -> Details {
    let token = &connection.token;
    let mut details = vec![
        ("apiEndpoint", json!(endpoint)),
        ("tokenId", json!(token.id)),
        ("tokenSource", json!(token.id_env)),
        ("agentTokenConfigured", json!(token.is_agents_own())),
        ("tlsVerified", json!(connection.verifies_tls)),
    ];
    if !connection.other_nodes.is_empty() {
        let others: Vec<String> = connection
            .other_nodes
            .iter()
            .map(PveNode::endpoint)
            .collect();
        let configured = json!(connection.node.endpoint());
        details.push(("configuredApiEndpoint", configured));
        details.push(("failoverApiEndpoints", json!(others.join(", "))));
    }
    if !connection.ignored_nodes.is_empty() {
        let ignored = connection.ignored_nodes.join(", ");
        details.push(("ignoredNodes", json!(ignored)));
    }
    if !unreached.is_empty() {
        details.push(("unreachableApiEndpoints", json!(unreached.join(", "))));
    }
    named(details)
}

fn named(details: Vec<(&str, Value)>) -> Details {
    details
        .into_iter()
        .map(|(name, value)| (name.to_string(), value))
        .collect()
}

pub(super) async fn look(env: &EnvSource, runtime: &PveRuntime) -> RawProbe {
    let connection = match PveConnection::from_env(env) {
        Ok(connection) => connection,
        Err(problem) => return unreachable(problem, Details::new()),
    };
    let configured = connection.node.endpoint();
    let trust = match trust_of(&connection) {
        Ok(trust) => trust,
        Err(problem) => return unreachable(problem, details_of(&connection, configured, &[])),
    };
    let call = PveCall {
        connection,
        request: read_of("/version"),
        display_command: format!("{PVESH_PROGRAM} get /version"),
        timeout: LOOK_CALL_LIMIT,
    };
    let connection = &call.connection;
    let sent = runtime.send(connection, &trust, &call.request, LOOK_CALL_LIMIT);
    let answered = match sent.await {
        Ok(answered) => answered,
        Err(unanswered) => {
            let (node, error) = (&unanswered.node, &unanswered.error);
            let mut unreached = unanswered.unreached_endpoints();
            if !unreached.is_empty() && error.is_unreachable() {
                unreached.push(node.endpoint());
            }
            let reason = if error.may_have_been_sent() {
                let (endpoint, limit) = (node.endpoint(), LOOK_CALL_LIMIT.as_millis());
                let closed = if error.kind == FailureKind::Reset {
                    " (the connection closed)"
                } else {
                    ""
                };
                format!("The Proxmox VE API at {endpoint} did not answer GET /version within {limit}ms{closed}.")
            } else {
                words::describe_no_answer(&call, &unanswered)
            };
            return unreachable(reason, details_of(connection, configured, &unreached));
        }
    };
    let (node, response) = (&answered.node, &answered.response);
    let (endpoint, status) = (node.endpoint(), response.status);
    let unreached = answered.unreached_endpoints();
    let mut details = details_of(connection, endpoint.clone(), &unreached);
    match status {
        200..=299 => {}
        300..=399 => {
            let reason = format!("The server at {endpoint} answered /version with a redirect (HTTP {status}). Point {PVE_HOST_ENV} at a Proxmox VE node's API itself.");
            return unreachable(reason, details);
        }
        _ => {
            let failure = words::http_failure(&call, node, response).error;
            let failure = failure.unwrap_or_default();
            let reason = failure.strip_prefix("Exit code 1: ").unwrap_or(&failure);
            return unreachable(reason.to_string(), details);
        }
    }
    let version = PveEnvelope::of_success(response).map(|envelope| envelope.data);
    let Some(JsValue::Object(version)) = version else {
        let reason = format!("The server at {endpoint} answered /version, but not as the Proxmox VE API does. Check that {PVE_HOST_ENV} and {PVE_PORT_ENV} point at a Proxmox VE node's API.");
        return unreachable(reason, details);
    };
    details.extend(named(cluster_details(runtime, connection, &trust).await));
    let version = version.get("version").and_then(JsValue::as_str);
    RawProbe {
        tool_version: version.map(str::to_string),
        reachable: true,
        details,
        ..RawProbe::default()
    }
}

/// The entries of `/cluster/status` that are of `kind`.
fn of_kind<'e>(entries: &'e [JsValue], kind: &'static str) -> impl Iterator<Item = &'e JsValue> {
    entries
        .iter()
        .filter(move |entry| entry.get("type").and_then(JsValue::as_str) == Some(kind))
}

/// A flag of an entry, which Proxmox VE writes as 1.
fn is_set(entry: &JsValue, flag: &str) -> bool {
    match entry.get(flag) {
        Some(JsValue::Bool(flag)) => *flag,
        Some(JsValue::Number(flag)) => *flag == 1.0,
        _ => false,
    }
}

/// How the cluster is, or why the agent does not know: the API answers it all the same.
async fn cluster_details(
    runtime: &PveRuntime,
    connection: &PveConnection,
    trust: &Trust,
) -> Vec<(&'static str, Value)> {
    let unknown = |why: String| vec![("clusterStatusError", json!(why))];
    let read = read_of("/cluster/status");
    let sent = runtime.send(connection, trust, &read, LOOK_CALL_LIMIT);
    let response = match sent.await {
        Ok(answered) => answered.response,
        Err(unanswered) => return unknown(shorten(&unanswered.error.message)),
    };
    let status = response.status;
    let entries = match PveEnvelope::of_success(&response).map(|envelope| envelope.data) {
        Some(JsValue::Array(entries)) => entries,
        _ if (200..300).contains(&status) => {
            return unknown("the answer to /cluster/status was not a list".to_string());
        }
        _ => {
            let reason = redact_text(&shorten(&response.reason));
            let said = format!("HTTP {status} {reason}");
            return unknown(said.trim_end().to_string());
        }
    };
    let online = of_kind(&entries, "node").filter(|node| is_set(node, "online"));
    let cluster = of_kind(&entries, "cluster").next();
    let name = cluster
        .and_then(|cluster| cluster.get("name"))
        .and_then(JsValue::as_str);
    vec![
        ("nodes", json!(of_kind(&entries, "node").count())),
        ("onlineNodes", json!(online.count())),
        // A node on its own is no cluster, and has no quorum to lose.
        (
            "quorate",
            json!(cluster.map(|cluster| is_set(cluster, "quorate"))),
        ),
        ("pveClusterName", json!(name)),
    ]
}

#[cfg(test)]
mod tests;
