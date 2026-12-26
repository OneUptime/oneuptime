//! What the agent says when the API did not do what it was asked.

use super::connection::{
    PveConnection, PveNode, AI_PVE_API_TOKEN_ID_ENV, AI_PVE_API_TOKEN_SECRET_ENV, PVE_CA_FILE_ENV,
    PVE_HOST_ENV, PVE_NODES_ENV, PVE_PORT_ENV, PVE_VERIFY_SSL_ENV,
};
use super::render::text_value;
use super::run::{PveEnvelope, Unanswered};
use super::{finish, redact_text, shown_answer, PveCall, RENDER_BUDGET_BYTES};
use crate::direct_http::{DirectError, DirectResponse, FailureKind};
use crate::proxmox::DEFAULT_PVE_PORT;
use crate::resource_ai::{never_ran, ResourceCommandExecutionResult};
use crate::xcp_ng_ai::is_loopback_host;
use crate::xcp_ng_ai::json::shorten;
use ou_config::js_json::JsObject;
use ou_resource_policy::proxmox::{ProxmoxApiMethod, ProxmoxApiRequest};

/// The certificate every Proxmox VE cluster signs its nodes' certificates with.
const CLUSTER_CA: &str = "/etc/pve/pve-root-ca.pem";

/// What Node calls a failure, as messages show it.
fn code_of(error: &DirectError) -> String {
    error
        .code
        .map_or_else(String::new, |code| format!(" ({code})"))
}

/// Why `PVE_CA_FILE` cannot be read (`describeCaProblem`).
pub(super) fn describe_ca_problem(ca_file: &str, problem: &str) -> String {
    format!("Could not read {PVE_CA_FILE_ENV}=\"{ca_file}\" ({problem}). Mount the cluster's CA certificate ({CLUSTER_CA} on any node) into the agent and point {PVE_CA_FILE_ENV} at it, or unset {PVE_CA_FILE_ENV}.")
}

/// What to do about a TLS handshake with `node` that failed.
fn describe_tls_advice(connection: &PveConnection, node: &PveNode, error: &DirectError) -> String {
    if error.code == Some("ERR_TLS_CERT_ALTNAME_INVALID") {
        let host = &node.host;
        return format!("Name the node in {PVE_HOST_ENV} and {PVE_NODES_ENV} by an address its certificate lists (pvenode cert info shows them on the node), or remove {PVE_CA_FILE_ENV} and set {PVE_VERIFY_SSL_ENV}=false to skip verification. It is \"{host}\" now.");
    }
    if !connection.verifies_tls {
        return format!(
            "Check that {PVE_PORT_ENV} is the API's HTTPS port ({DEFAULT_PVE_PORT} by default)."
        );
    }
    match &connection.ca_file {
        Some(ca_file) => format!("The API's certificate does not chain to {PVE_CA_FILE_ENV}=\"{ca_file}\": mount the cluster's own CA certificate ({CLUSTER_CA} on any node) there, or remove {PVE_CA_FILE_ENV} and set {PVE_VERIFY_SSL_ENV}=false to skip verification."),
        None => format!("Proxmox VE ships a self-signed certificate: set {PVE_CA_FILE_ENV} to the cluster's CA certificate ({CLUSTER_CA} on any node, mounted into the agent), or set {PVE_VERIFY_SSL_ENV}=false to skip verification (the collector's default)."),
    }
}

/// Why a node could not be reached, as the clause behind its address
/// (`describeConnectFailure`).
fn describe_connect_failure(node: &PveNode, error: &DirectError) -> String {
    if error.kind == FailureKind::ConnectTimeout {
        return error.message.clone();
    }
    let (host, code) = (&node.host, code_of(error));
    match error.code {
        Some("ECONNREFUSED") => "nothing is listening there (connection refused)".to_string(),
        Some("ENOTFOUND" | "EAI_AGAIN") => format!("the name \"{host}\" does not resolve{code}"),
        Some("EHOSTUNREACH" | "ENETUNREACH") => format!("there is no route to it{code}"),
        _ => format!("{}{code}", shorten(&error.message)),
    }
}

/// Why no node could be reached, and which setting to look at.
fn describe_unreachable(connection: &PveConnection, unanswered: &Unanswered) -> String {
    let host = &connection.node.host;
    let own_container = if is_loopback_host(host) {
        format!(" {PVE_HOST_ENV} is \"{host}\", which inside the agent's container is the container itself: set it to a node's address.")
    } else {
        String::new()
    };
    let Unanswered {
        node,
        error,
        unreached,
    } = unanswered;
    if unreached.is_empty() {
        let (endpoint, why) = (node.endpoint(), describe_connect_failure(node, error));
        return format!("Could not connect to the Proxmox VE API at {endpoint}: {why}. Check {PVE_HOST_ENV} (any node of the cluster) and {PVE_PORT_ENV} ({DEFAULT_PVE_PORT} by default), and that the agent's network reaches it.{own_container}");
    }
    let shown = |node: &PveNode, error: &DirectError| {
        let why = describe_connect_failure(node, error);
        format!("{}: {why}", node.endpoint())
    };
    let mut nodes: Vec<String> = unreached
        .iter()
        .map(|(node, error)| shown(node, error))
        .collect();
    nodes.push(shown(node, error));
    let nodes = nodes.join("; ");
    format!("Could not connect to the Proxmox VE API of any node. {nodes}. Check {PVE_HOST_ENV} and {PVE_NODES_ENV} (every node's own address) and {PVE_PORT_ENV} ({DEFAULT_PVE_PORT} by default), and that the agent's network reaches them.{own_container}")
}

/// A call that got no answer, and whether it may have been carried out all the same
/// (`describeTransportFailure`).
pub(super) fn describe_no_answer(call: &PveCall, unanswered: &Unanswered) -> String {
    let error = &unanswered.error;
    let (endpoint, code) = (unanswered.node.endpoint(), code_of(error));
    let what = call.shown_request();
    let may_be_done = if call.request.method == ProxmoxApiMethod::Post {
        format!(" \"{}\" may still have been carried out: read the guest's or service's state (or the node's tasks) before trying it again.", call.display_command)
    } else {
        String::new()
    };
    match error.kind {
        FailureKind::Tls => {
            let why = shorten(&error.message);
            let advice = describe_tls_advice(&call.connection, &unanswered.node, error);
            format!("The TLS handshake with the Proxmox VE API at {endpoint} failed{code}: {why}. {advice}")
        }
        FailureKind::Connect | FailureKind::ConnectTimeout => {
            describe_unreachable(&call.connection, unanswered)
        }
        FailureKind::Timeout => {
            let limit = call.timeout.as_millis();
            format!("Killed (timeout {limit}ms): the Proxmox VE API at {endpoint} did not answer {what} in time.{may_be_done}")
        }
        FailureKind::Reset => format!("The connection to the Proxmox VE API at {endpoint} closed before it answered {what}{code}.{may_be_done}"),
    }
}

/// The result of a call that got no answer. One that may have reached the API has output, so
/// that it does not read as a command that never ran.
pub(super) fn no_answer(call: &PveCall, unanswered: &Unanswered) -> ResourceCommandExecutionResult {
    let message = describe_no_answer(call, unanswered);
    let is_sent = unanswered.error.may_have_been_sent();
    let said = if is_sent {
        message.clone()
    } else {
        String::new()
    };
    ResourceCommandExecutionResult {
        stderr: said,
        ..never_ran(message)
    }
}

/// The result of a call that was answered with a redirect: the API has none, so nothing
/// happened there.
pub(super) fn redirected(
    call: &PveCall,
    node: &PveNode,
    response: &DirectResponse,
) -> ResourceCommandExecutionResult {
    let to = response
        .header("location")
        .map_or_else(String::new, |target| {
            format!(" to {}", redact_text(&shorten(target)))
        });
    let (endpoint, what, status) = (node.endpoint(), call.shown_request(), response.status);
    never_ran(format!("The server at {endpoint} answered {what} with a redirect (HTTP {status}{to}), which the agent never follows. Point {PVE_HOST_ENV} (and {PVE_PORT_ENV}) at a Proxmox VE node's API itself, not at a proxy or a login page."))
}

/// The result of an answer that is not the API's.
pub(super) fn not_the_api(
    node: &PveNode,
    response: &DirectResponse,
) -> ResourceCommandExecutionResult {
    let kind = response
        .header("content-type")
        .map_or_else(String::new, |kind| format!(" ({})", shorten(kind)));
    let (endpoint, status) = (node.endpoint(), response.status);
    finish(
        1,
        &limited(&response.body),
        &format!("HTTP {status}: the answer is not the Proxmox VE API's JSON{kind}"),
        Some(format!("Exit code 1: the server at {endpoint} answered, but not as the Proxmox VE API does (its answer is not JSON). Check that {PVE_HOST_ENV} and {PVE_PORT_ENV} point at a Proxmox VE node's API (port {DEFAULT_PVE_PORT} by default).")),
    )
}

/// A body that is not the API's JSON, cut at a line when it is long (`limitRawText`).
fn limited(body: &str) -> String {
    if body.len() <= RENDER_BUDGET_BYTES {
        return body.to_string();
    }
    let head = body.floor_char_boundary(RENDER_BUDGET_BYTES);
    let kept = body
        .get(..head)
        .and_then(|head| head.rsplit_once('\n'))
        .map_or("", |(lines, _)| lines);
    format!("{kept}\n... [the rest of the answer is not shown]")
}

/// What the API has against single parameters, as one line (`describeParameterErrors`).
fn describe_parameter_errors(errors: &JsObject) -> String {
    let errors: Vec<String> = errors
        .iter()
        .map(|(name, problem)| format!("{name}: {}", shorten(&text_value(problem))))
        .collect();
    errors.join("; ")
}

/// The result of a call the API refused or could not carry out, with its own reason, which it
/// writes into the status line (`describeHttpFailure`).
pub(super) fn http_failure(
    call: &PveCall,
    node: &PveNode,
    response: &DirectResponse,
) -> ResourceCommandExecutionResult {
    let status = response.status;
    let envelope = if response.truncated {
        None
    } else {
        PveEnvelope::read(&response.body)
    };
    let parameters = envelope
        .as_ref()
        .and_then(|envelope| envelope.errors.as_ref())
        .map_or_else(String::new, describe_parameter_errors);
    let said = [shorten(&response.reason), parameters];
    let said: Vec<&str> = said
        .iter()
        .map(String::as_str)
        .filter(|part| !part.is_empty())
        .collect();
    // On its own: inside a sentence the redactor may not know a secret.
    let said = redact_text(&said.join(": "));
    let token = &call.connection.token;
    let shown_token = format!("\"{}\" ({})", token.id, token.id_env);
    let privilege = describe_required_privilege(&call.request);
    let advice = match status {
        401 => format!(" The API did not accept the token {shown_token}: check the token id (user@realm!tokenname) and its secret ({}), and that the token still exists and has not expired. Once it is accepted, this call typically needs {privilege}.", token.secret_env),
        403 => {
            let own_token = if call.request.method == ProxmoxApiMethod::Post && !token.is_agents_own() {
                format!(" The collector's token is meant to stay read-only (PVEAuditor): give the AI agent a token of its own with this privilege in {AI_PVE_API_TOKEN_ID_ENV} and {AI_PVE_API_TOKEN_SECRET_ENV}.")
            } else {
                String::new()
            };
            format!(" The token {shown_token} lacks the permission for this call: it typically needs {privilege}. Grant it under Datacenter → Permissions (to the token itself when it has privilege separation).{own_token}")
        }
        404 | 501 => format!(" This Proxmox VE version may not have {}, or the node, guest or task it names does not exist.", call.request.path),
        595 | 596 => format!(" The node the agent talks to ({}) could not reach the node this call is for: that node may be offline or cut off from the cluster network.", node.host),
        _ => String::new(),
    };
    let (shown, in_brackets) = if said.is_empty() {
        (String::new(), String::new())
    } else {
        (format!(" {said}"), format!(" ({said})"))
    };
    let stdout = envelope
        .filter(|envelope| !envelope.data.is_null())
        .map_or_else(String::new, |envelope| {
            shown_answer(&envelope.data, call.request.output_format)
        });
    finish(
        1,
        &stdout,
        &format!("HTTP {status}{shown}"),
        Some(format!(
            "Exit code 1: the Proxmox VE API answered HTTP {status}{in_brackets}.{advice}"
        )),
    )
}

/// The privilege a call typically needs, for a 401 or a 403. The PVEAuditor role on "/" covers
/// what is read, but for a node's logs and the guest agent; a change needs a role of its own
/// (`describeRequiredPrivilege`).
fn describe_required_privilege(request: &ProxmoxApiRequest) -> String {
    let segments: Vec<&str> = request.path.split('/').skip(1).collect();
    let segment = |at: usize| segments.get(at).copied().unwrap_or_default();
    let (area, node, part) = (segment(0), segment(1), segment(2));
    let (vmid, action) = (segment(3), segment(4));
    if request.method == ProxmoxApiMethod::Post {
        return if part == "services" {
            format!("Sys.Modify on /nodes/{node} (of the built-in roles only Administrator has it: give the AI agent's token a role of its own with Sys.Modify)")
        } else if action == "migrate" {
            format!("VM.Migrate on /vms/{vmid} (the PVEVMAdmin role has it)")
        } else {
            format!("VM.PowerMgmt on /vms/{vmid} (the PVEVMUser role has it)")
        };
    }
    let is_of_a_node = area == "nodes";
    match part {
        "syslog" | "journal" if is_of_a_node => format!("Sys.Syslog on /nodes/{node} (the PVEAuditor role does not have it: give the token a role with Sys.Syslog)"),
        _ if action == "agent" => format!("VM.GuestAgent.Audit on /vms/{vmid} on Proxmox VE 9 (VM.Monitor on Proxmox VE 8)"),
        "apt" if is_of_a_node => format!("Sys.Modify on /nodes/{node} on most Proxmox VE versions (the PVEAuditor role does not have it)"),
        "qemu" | "lxc" if is_of_a_node && !vmid.is_empty() => format!("VM.Audit on /vms/{vmid} (the PVEAuditor role on / has it)"),
        _ if area == "storage" || part == "storage" => "Datastore.Audit (the PVEAuditor role on / has it)".to_string(),
        _ if area == "pools" => "Pool.Audit (the PVEAuditor role on / has it)".to_string(),
        _ => "Sys.Audit on the path it reads (the PVEAuditor role on / has it)".to_string(),
    }
}

#[cfg(test)]
mod tests;
