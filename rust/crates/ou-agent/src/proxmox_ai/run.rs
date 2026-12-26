//! One call to the cluster's API and, when it is a change that started a task, that task.

use super::connection::{PveConnection, PveNode, PVE_API_BASE_PATH};
use super::render::text_value;
use super::{finish, redact_text, shown_answer, words, PveCall};
use crate::direct_http::{
    direct_transport, file_problem, DirectError, DirectRequest, DirectResponse, DirectTransport,
    FailureKind, Trust,
};
use crate::resource_ai::{never_ran, ResourceAiConfig, ResourceCommandExecutionResult};
use crate::xcp_ng_ai::json::shorten;
use http::Method;
use ou_config::js_json::{self, JsObject, JsValue};
use ou_resource_policy::proxmox::{
    parse_proxmox_command, ProxmoxApiMethod, ProxmoxApiRequest, PVESH_PROGRAM,
};
use parking_lot::Mutex;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::time::Instant;
use tracing::{debug, warn};

/// How much of an answer is read. A longer one is not printed at all: cut, it could end in the
/// middle of a secret, which the redactor would not know.
pub(super) const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// How long a node may take to accept a connection and the TLS handshake while others are left
/// to ask. One that is down seldom refuses: its address does not answer any more.
pub(super) const CONNECT_ATTEMPT_LIMIT: Duration = Duration::from_secs(5);

/// How often the task of a change is asked about.
const TASK_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// How long before the end of a command's time its task is given up on, so that what is known
/// of it is reported before anything gives up on the command.
pub(super) const TASK_WAIT_HEADROOM: Duration = Duration::from_millis(1_500);

/// The most lines of a failed task's log that are printed.
pub(super) const MAX_TASK_LOG_LINES: usize = 50;

/// What `encodeURIComponent` leaves as it is.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// The endpoint of the node that answered this agent last.
static ANSWERED_LAST: LazyLock<Arc<Mutex<Option<String>>>> = LazyLock::new(Arc::default);

/// How the agent calls an API: tests answer in its place.
pub(super) struct PveRuntime {
    pub(super) transport: DirectTransport,
    pub(super) user_agent: String,
    /// The endpoint of the node that answered last. It is asked first, so that a node that went
    /// down is waited for once, and not by every command.
    pub(super) answered_last: Arc<Mutex<Option<String>>>,
}

/// An answer, the node it came from, and the nodes that could not be reached before that one.
#[derive(Debug)]
pub(super) struct Answered {
    pub(super) response: DirectResponse,
    pub(super) node: PveNode,
    pub(super) unreached: Vec<(PveNode, DirectError)>,
}

/// No answer: the node asked last and what became of it, and the nodes that could not be
/// reached before that one.
#[derive(Debug)]
pub(super) struct Unanswered {
    pub(super) node: PveNode,
    pub(super) error: DirectError,
    pub(super) unreached: Vec<(PveNode, DirectError)>,
}

fn endpoints_of(nodes: &[(PveNode, DirectError)]) -> Vec<String> {
    nodes.iter().map(|(node, _)| node.endpoint()).collect()
}

impl Answered {
    pub(super) fn unreached_endpoints(&self) -> Vec<String> {
        endpoints_of(&self.unreached)
    }
}

impl Unanswered {
    pub(super) fn unreached_endpoints(&self) -> Vec<String> {
        endpoints_of(&self.unreached)
    }
}

/// What the API wraps every answer in: `{"data": ...}`, and what it has against single
/// parameters.
#[derive(Debug)]
pub(super) struct PveEnvelope {
    pub(super) data: JsValue,
    pub(super) errors: Option<JsObject>,
}

impl PveEnvelope {
    /// The envelope, or `None` when the body is not one (`parseProxmoxEnvelope`).
    pub(super) fn read(body: &str) -> Option<Self> {
        let JsValue::Object(mut envelope) = js_json::parse(body)? else {
            return None;
        };
        let errors = match envelope.take("errors") {
            Some(JsValue::Object(errors)) => Some(errors),
            _ => None,
        };
        Some(Self {
            data: envelope.take("data").unwrap_or_default(),
            errors,
        })
    }

    /// The envelope of an answer that says the call went well.
    pub(super) fn of_success(response: &DirectResponse) -> Option<Self> {
        let is_whole = (200..300).contains(&response.status) && !response.truncated;
        is_whole.then(|| Self::read(&response.body)).flatten()
    }
}

/// `application/x-www-form-urlencoded`, as a query and as a body.
fn encode_params(params: &[(String, String)]) -> String {
    let encoded = |text: &str| utf8_percent_encode(text, URI_COMPONENT).to_string();
    let pairs: Vec<String> = params
        .iter()
        .map(|(name, value)| format!("{}={}", encoded(name), encoded(value)))
        .collect();
    pairs.join("&")
}

/// The path of a request on a node, with the parameters of a read as its query. Each segment is
/// encoded on its own: a task's id holds ":", "@" and "!".
fn request_path(request: &ProxmoxApiRequest) -> String {
    let segments: Vec<String> = request
        .path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| utf8_percent_encode(segment, URI_COMPONENT).to_string())
        .collect();
    let path = format!("{PVE_API_BASE_PATH}/{}", segments.join("/"));
    if request.method == ProxmoxApiMethod::Get && !request.params.is_empty() {
        format!("{path}?{}", encode_params(&request.params))
    } else {
        path
    }
}

/// Whose certificates the API may present, or why `PVE_CA_FILE` cannot be read.
pub(super) fn trust_of(connection: &PveConnection) -> Result<Trust, String> {
    match &connection.ca_file {
        Some(ca_file) => std::fs::read(ca_file)
            .map(|pem| Trust::Only(String::from_utf8_lossy(&pem).into_owned()))
            .map_err(|err| words::describe_ca_problem(ca_file, &file_problem(&err))),
        None if connection.verifies_tls => Ok(Trust::Agent),
        None => Ok(Trust::Anyone),
    }
}

/// The task a change started.
struct PveTask {
    upid: String,
}

/// What became of a task, as far as it was followed.
struct TaskOutcome {
    /// Printed below the API's answer.
    summary: String,
    /// Proxmox VE's own error, when the task failed.
    failure: Option<String>,
}

impl PveTask {
    /// The task an answer names, if it names one.
    fn of(data: &JsValue) -> Option<Self> {
        let upid = data.as_str().filter(|text| text.starts_with("UPID:"))?;
        Some(Self {
            upid: upid.to_string(),
        })
    }

    /// The read of `what` of it (`status`, `log`), which is the policy's, as every read is.
    fn read(&self, what: &str, options: &[&str]) -> Option<ProxmoxApiRequest> {
        let node = self.upid.split(':').nth(1)?;
        let path = format!("/nodes/{node}/tasks/{}/{what}", self.upid);
        let words = [PVESH_PROGRAM, "get", path.as_str()].into_iter();
        let argv: Vec<String> = words
            .chain(options.iter().copied())
            .map(str::to_string)
            .collect();
        parse_proxmox_command(&argv).ok()
    }

    /// What the agent could not find out does not undo the change: it was taken.
    fn unknown(&self, why: &str, advice: &str) -> TaskOutcome {
        TaskOutcome {
            summary: format!(
                "The agent could not follow task {}{why}. {advice}",
                self.upid
            ),
            failure: None,
        }
    }
}

/// How long since `started`, in seconds with one decimal at most.
fn seconds_since(started: Instant) -> f64 {
    (started.elapsed().as_secs_f64() * 10.0).round() / 10.0
}

/// What is left of `limit` since `started`, in whole milliseconds.
fn left_of(limit: Duration, started: Instant) -> Duration {
    let spent = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    limit.saturating_sub(Duration::from_millis(spent))
}

impl PveRuntime {
    /// How the agent calls a real one.
    pub(super) fn real(config: &ResourceAiConfig) -> Self {
        Self {
            transport: direct_transport(),
            user_agent: config.user_agent(),
            answered_last: Arc::clone(&ANSWERED_LAST),
        }
    }

    /// The nodes in the order they are asked: the one that answered last, then `PVE_HOST`'s,
    /// then the others of `PVE_NODES`.
    fn nodes_in_turn(&self, connection: &PveConnection) -> Vec<PveNode> {
        let mut nodes = vec![connection.node.clone()];
        nodes.extend(connection.other_nodes.iter().cloned());
        let answered_last = self.answered_last.lock().clone();
        let at = nodes
            .iter()
            .position(|node| Some(node.endpoint()) == answered_last);
        if let Some(at) = at {
            let first = nodes.remove(at);
            nodes.insert(0, first);
        }
        nodes
    }

    /// Sends a request to the first node that can be reached, within `limit` for all of them
    /// together (`sendVia`). Only one that certainly never reached a node goes to the next: a
    /// change that may have been carried out is never sent again, and a certificate that is not
    /// trusted is a setting to correct.
    pub(super) async fn send(
        &self,
        connection: &PveConnection,
        trust: &Trust,
        request: &ProxmoxApiRequest,
        limit: Duration,
    ) -> Result<Answered, Unanswered> {
        let started = Instant::now();
        let nodes = self.nodes_in_turn(connection);
        let mut unreached: Vec<(PveNode, DirectError)> = Vec::new();
        for (index, node) in nodes.iter().enumerate() {
            let is_last = index + 1 == nodes.len();
            let left = left_of(limit, started);
            if left.is_zero() {
                break;
            }
            let mut outgoing = self.outgoing(connection, trust, request, node, left);
            outgoing.connect_timeout = (!is_last).then_some(CONNECT_ATTEMPT_LIMIT.min(left));
            let endpoint = node.endpoint();
            // The path and the endpoint only: never a header or a body.
            debug!(method = %outgoing.method, path = %outgoing.path, %endpoint, "Calling the Proxmox VE API");
            let error = match (self.transport)(outgoing).await {
                Ok(response) => {
                    if !unreached.is_empty() {
                        warn!(answered_by = %endpoint, unreached = unreached.len(), "The Proxmox VE API of a node could not be reached, so the agent calls another node of PVE_NODES.");
                    }
                    *self.answered_last.lock() = Some(endpoint);
                    return Ok(Answered {
                        response,
                        node: node.clone(),
                        unreached,
                    });
                }
                Err(error) => error,
            };
            if !error.is_unreachable() {
                return Err(Unanswered {
                    node: node.clone(),
                    error,
                    unreached,
                });
            }
            unreached.push((node.clone(), error));
        }
        // Asked last, or given up on when the time was over.
        let (node, error) = unreached.pop().unwrap_or_else(|| {
            let words = format!("no connection within {}ms", limit.as_millis());
            let error = DirectError::new(FailureKind::ConnectTimeout, words, None);
            (connection.node.clone(), error)
        });
        Err(Unanswered {
            node,
            error,
            unreached,
        })
    }

    /// Sends a read to one node after another until one answers, each within `limit`: the
    /// answer, and the address it is from. A read changes nothing, so a node that gives no
    /// answer moves it on, whatever became of the call there.
    pub(super) async fn read(
        &self,
        connection: &PveConnection,
        trust: &Trust,
        request: &ProxmoxApiRequest,
        limit: Duration,
    ) -> Result<(DirectResponse, String), String> {
        let nodes = self.nodes_in_turn(connection);
        let mut why = String::new();
        for (index, node) in nodes.iter().enumerate() {
            let is_last = index + 1 == nodes.len();
            let mut outgoing = self.outgoing(connection, trust, request, node, limit);
            outgoing.connect_timeout = (!is_last).then_some(CONNECT_ATTEMPT_LIMIT);
            let endpoint = node.endpoint();
            let address = format!("{endpoint}{}", outgoing.path);
            debug!(%address, "Reading from the Proxmox VE API");
            match (self.transport)(outgoing).await {
                Ok(response) => {
                    *self.answered_last.lock() = Some(endpoint);
                    return Ok((response, address));
                }
                Err(error) => why = error.message,
            }
        }
        Err(format!("no node's Proxmox VE API answered: {why}"))
    }

    fn outgoing(
        &self,
        connection: &PveConnection,
        trust: &Trust,
        request: &ProxmoxApiRequest,
        node: &PveNode,
        timeout: Duration,
    ) -> DirectRequest {
        let token = &connection.token;
        let header = |name: &str, value: String| (name.to_string(), value);
        let mut headers = vec![
            header(
                "Authorization",
                format!("PVEAPIToken={}={}", token.id, token.secret),
            ),
            header("Accept", "application/json".to_string()),
            header("User-Agent", self.user_agent.clone()),
        ];
        let (method, body) = match request.method {
            ProxmoxApiMethod::Get => (Method::GET, None),
            ProxmoxApiMethod::Post => (Method::POST, Some(encode_params(&request.params))),
        };
        if let Some(body) = &body {
            let form = "application/x-www-form-urlencoded".to_string();
            headers.push(header("Content-Type", form));
            headers.push(header("Content-Length", body.len().to_string()));
        }
        DirectRequest {
            method,
            is_https: true,
            host: node.host.clone(),
            port: node.port,
            path: request_path(request),
            headers,
            body,
            trust: trust.clone(),
            server_name: None,
            timeout,
            connect_timeout: None,
            max_response_bytes: MAX_RESPONSE_BYTES,
        }
    }

    /// Carries out one command (`runCall`).
    pub(super) async fn run(&self, call: &PveCall) -> ResourceCommandExecutionResult {
        let started = Instant::now();
        let trust = match trust_of(&call.connection) {
            Ok(trust) => trust,
            Err(problem) => return never_ran(problem),
        };
        let sent = self.send(&call.connection, &trust, &call.request, call.timeout);
        let (response, node) = match sent.await {
            Ok(answered) => (answered.response, answered.node),
            Err(unanswered) => return words::no_answer(call, &unanswered),
        };
        match response.status {
            200..=299 => {}
            300..=399 => return words::redirected(call, &node, &response),
            _ => return words::http_failure(call, &node, &response),
        }
        if response.truncated {
            let note = format!("[The Proxmox VE API's answer is larger than {MAX_RESPONSE_BYTES} bytes, so the agent does not print it. Ask for less: most lists take --limit, and /cluster/resources takes --type.]");
            return finish(0, &note, "", None);
        }
        let Some(envelope) = PveEnvelope::read(&response.body) else {
            return words::not_the_api(&node, &response);
        };
        let answer = shown_answer(&envelope.data, call.request.output_format);
        let task = match call.request.method {
            ProxmoxApiMethod::Get => None,
            ProxmoxApiMethod::Post => PveTask::of(&envelope.data),
        };
        let Some(task) = task else {
            return finish(0, &answer, "", None);
        };
        let outcome = self.follow(call, &trust, &task, started).await;
        let stdout = format!("{answer}\n\n{}", outcome.summary);
        match outcome.failure {
            Some(failure) => {
                let error = format!(
                    "Exit code 1: Proxmox VE task {} failed: {failure}",
                    task.upid
                );
                finish(1, &stdout, "", Some(error))
            }
            None => finish(0, &stdout, "", None),
        }
    }

    /// Asks about the task of a change until it ends or the command's time is nearly over
    /// (`followTask`). When it cannot be read, that ends the wait and not the command: Proxmox
    /// VE took the change.
    async fn follow(
        &self,
        call: &PveCall,
        trust: &Trust,
        task: &PveTask,
        started: Instant,
    ) -> TaskOutcome {
        let upid = &task.upid;
        let Some(status_read) = task.read("status", &[]) else {
            return task.unknown("", "Look at it in the task list of its node.");
        };
        let how_to_check = format!("{PVESH_PROGRAM} get {}", status_read.path);
        let limit = call.timeout.saturating_sub(TASK_WAIT_HEADROOM);
        loop {
            let left = left_of(limit, started);
            if left.is_zero() {
                let waited = seconds_since(started);
                return TaskOutcome {
                    summary: format!("Task {upid} was still running when the agent stopped waiting ({waited} s after the call). Follow it with: {how_to_check}"),
                    failure: None,
                };
            }
            let check = format!("Check it with: {how_to_check}");
            let sent = self.send(&call.connection, trust, &status_read, left).await;
            let response = match sent {
                Ok(answered) => answered.response,
                Err(unanswered) => {
                    let why = shorten(&unanswered.error.message);
                    return task.unknown(&format!(" ({why})"), &check);
                }
            };
            let status = PveEnvelope::of_success(&response).map(|envelope| envelope.data);
            let Some(JsValue::Object(status)) = status else {
                let reason = redact_text(&shorten(&response.reason));
                let gap = if reason.is_empty() { "" } else { " " };
                let why = format!(" (HTTP {}{gap}{reason})", response.status);
                return task.unknown(&why, &check);
            };
            if status.get("status").and_then(JsValue::as_str) == Some("stopped") {
                let ended = status.get("exitstatus").and_then(JsValue::as_str);
                let ended = redact_text(ended.unwrap_or_default());
                return self.ended(call, trust, task, &ended, started).await;
            }
            tokio::time::sleep(TASK_POLL_INTERVAL.min(left_of(limit, started))).await;
        }
    }

    /// What a task that ended with `status` came to.
    async fn ended(
        &self,
        call: &PveCall,
        trust: &Trust,
        task: &PveTask,
        status: &str,
        started: Instant,
    ) -> TaskOutcome {
        let upid = &task.upid;
        if status == "OK" {
            return TaskOutcome {
                summary: format!("Task {upid} finished: OK"),
                failure: None,
            };
        }
        let how_to_read = task.read("log", &[]).map_or_else(
            || "Look at its log in the task list of its node.".to_string(),
            |read| format!("Read its log with: {PVESH_PROGRAM} get {}", read.path),
        );
        if status.starts_with("WARNINGS") {
            let status = shorten(status);
            return TaskOutcome {
                summary: format!("Task {upid} finished with {status}. {how_to_read}"),
                failure: None,
            };
        }
        let failure = match shorten(status) {
            said if said.is_empty() => "(no exit status)".to_string(),
            said => said,
        };
        let log = self.log_of(call, trust, task, started).await;
        let log = match log.as_deref() {
            Some("") => String::new(),
            Some(lines) => format!("\nTask log (first {MAX_TASK_LOG_LINES} lines):\n{lines}"),
            None => format!("\n{how_to_read}"),
        };
        TaskOutcome {
            summary: format!("Task {upid} failed: {failure}{log}"),
            failure: Some(failure),
        }
    }

    /// The first lines of a task's log, or `None` when they cannot be read (`readTaskLog`).
    async fn log_of(
        &self,
        call: &PveCall,
        trust: &Trust,
        task: &PveTask,
        started: Instant,
    ) -> Option<String> {
        let read = task.read("log", &["--limit", &MAX_TASK_LOG_LINES.to_string()])?;
        let left = left_of(call.timeout, started);
        let sent = self.send(&call.connection, trust, &read, left).await;
        let envelope = PveEnvelope::of_success(&sent.ok()?.response)?;
        let lines: Vec<String> = envelope
            .data
            .as_array()?
            .iter()
            .take(MAX_TASK_LOG_LINES)
            .map(|line| match line.as_object() {
                Some(line) => line.get("t").map(text_value).unwrap_or_default(),
                None => text_value(line),
            })
            .collect();
        Some(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests;
