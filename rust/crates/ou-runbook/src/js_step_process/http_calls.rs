//! A JavaScript step's HTTP calls, as a global Runner makes them (Node's `SandboxHttpChannel`).
//!
//! The step's process is not taken at its word: code that got out of its interpreter may send
//! anything, and the Runner it sends it to runs every project's steps. So each limit the
//! interpreter holds a script to is held here again, by the Runner's own count: how large a call
//! is and all of them together, how many are in flight, how long one lasts, and how much the
//! responses bring back together. Nothing a call says of itself widens one.
//!
//! The calls belong to [`HttpCalls`]: when the step ends, however it ends, they end with it.

use crate::runner_runtime::TRUNCATED_OUTPUT_MARKER;
use async_trait::async_trait;
use ou_sandbox::{
    AgentTlsOptions, BodyFailure, DnsLookup, HttpBridge, HttpBridgeAnswer, HttpBridgeRequest,
    HttpBridgeResponse, HttpBudgetTracker, HttpCallSize, SandboxError, MAX_HTTP_CONFIG_BYTES,
    MAX_HTTP_REQUEST_BYTES, MAX_HTTP_RESPONSE_BYTES, MAX_HTTP_URL_BYTES, MAX_PENDING_HTTP_REQUESTS,
};
use std::collections::HashMap;
use std::net::{IpAddr, ToSocketAddrs as _};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::Instant;

/// What a call is told when a step has as many in flight as it may
/// (`TOO_MANY_PENDING_HTTP_REQUESTS_MESSAGE`).
const TOO_MANY_PENDING_HTTP_REQUESTS_MESSAGE: &str = "Too many pending HTTP requests";

/// What an error tells the step at most (`MAX_SANDBOX_ERROR_MESSAGE_LENGTH`).
pub(super) const MAX_ERROR_MESSAGE_CHARS: usize = 10_000;

/// How long a call's URL may be here. The interpreter counts the URL as the script gives it, and
/// its config; it then writes the config's `baseURL` and `params` into the URL, where a byte may
/// take three (`%20`). So this never refuses what the interpreter let through.
const MAX_CALL_URL_BYTES: usize = 3 * (MAX_HTTP_URL_BYTES + MAX_HTTP_CONFIG_BYTES);

/// How much a call's headers and TLS settings may measure here: what its config may, a password
/// written in base64 and the headers the interpreter adds included.
const MAX_CALL_SETTINGS_BYTES: usize = 2 * MAX_HTTP_CONFIG_BYTES;

/// How much a step's calls may send in all. The interpreter counts the data as the script gives
/// it, up to [`MAX_HTTP_REQUEST_BYTES`]; sent as a form, a byte of it may take three.
const MAX_SENT_BYTES: usize = 3 * MAX_HTTP_REQUEST_BYTES;

/// How many of a step's names are looked up at once.
const MAX_LOOKUPS_AT_ONCE: usize = 16;

/// What became of a call the step's process sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CallStart {
    /// It is being made, and will be answered.
    Made,
    /// It is not made: this is what to answer.
    Refused(String),
    /// Its number is that of a call in flight: this is not the step's interpreter talking.
    NumberInUse,
}

/// How a call ended.
#[derive(Debug)]
pub(super) enum CallEnd {
    /// The step waits on it: its number, and the response or why there is none.
    ToAnswer(u64, Result<HttpBridgeResponse, String>),
    /// The step had given it up, so nobody waits on it.
    GivenUp,
}

/// The calls of one step.
#[derive(Debug)]
pub(super) struct HttpCalls {
    bridge: Arc<dyn HttpBridge>,
    /// What the calls may still send, and their responses still bring back.
    budget: Arc<HttpBudgetTracker>,
    /// When the step's process is stopped, and every call with it.
    deadline: Instant,
    /// Every call being made, those the step gave up and that are not quite over included.
    tasks: JoinSet<Result<HttpBridgeAnswer, SandboxError>>,
    /// The calls the step waits on, by their numbers.
    in_flight: HashMap<u64, AbortHandle>,
}

impl HttpCalls {
    pub(super) fn new(bridge: Arc<dyn HttpBridge>, deadline: Instant) -> Self {
        Self {
            bridge,
            budget: Arc::new(HttpBudgetTracker::new(
                MAX_SENT_BYTES,
                MAX_HTTP_RESPONSE_BYTES,
                MAX_CALL_SETTINGS_BYTES,
                MAX_CALL_URL_BYTES,
                MAX_PENDING_HTTP_REQUESTS,
            )),
            deadline,
            tasks: JoinSet::new(),
            in_flight: HashMap::new(),
        }
    }

    /// Whether another call may be taken now. Calls given up take a moment to end: a process that
    /// makes and gives up calls faster than they end waits for them.
    pub(super) fn has_room(&self) -> bool {
        self.tasks.len() < 2 * MAX_PENDING_HTTP_REQUESTS
    }

    /// Starts call `id`, unless it is over a limit (`SandboxHttpChannel.handle`).
    pub(super) fn start(&mut self, id: u64, mut request: HttpBridgeRequest) -> CallStart {
        if self.in_flight.contains_key(&id) {
            return CallStart::NumberInUse;
        }
        if self.in_flight.len() >= MAX_PENDING_HTTP_REQUESTS {
            return CallStart::Refused(TOO_MANY_PENDING_HTTP_REQUESTS_MESSAGE.to_string());
        }
        if let Err(refusal) = self.budget.reserve_request(size_of(&request)) {
            return CallStart::Refused(refusal.to_string());
        }
        let step_ends_in = self.deadline.saturating_duration_since(Instant::now());
        let time_limit = Duration::from_millis(request.timeout_ms).min(step_ends_in);
        request.timeout_ms = u64::try_from(time_limit.as_millis()).unwrap_or(u64::MAX);
        request.max_response_bytes = request
            .max_response_bytes
            .min(self.budget.remaining_response_bytes());
        let bridge = Arc::clone(&self.bridge);
        let budget = Arc::clone(&self.budget);
        let call = self.tasks.spawn(async move {
            let asked = bridge.execute_within(request, budget.answers());
            match tokio::time::timeout(time_limit, asked).await {
                Ok(outcome) => outcome,
                Err(_) => Err(SandboxError::HttpError(format!(
                    "timeout of {}ms exceeded",
                    time_limit.as_millis()
                ))),
            }
        });
        self.in_flight.insert(id, call);
        CallStart::Made
    }

    /// The step no longer waits on call `id`: it is stopped, and its place is free. The call may
    /// have been answered a moment before, and then there is nothing to stop.
    pub(super) fn give_up(&mut self, id: u64) {
        if let Some(call) = self.in_flight.remove(&id) {
            call.abort();
        }
    }

    /// Waits for the next call to end; none at once when none is being made. A call's place is
    /// free before its answer is there to read, so a step with every place taken can start the
    /// next call as soon as it has it. Dropped before it is done, it loses nothing.
    pub(super) async fn next_end(&mut self) -> Option<CallEnd> {
        let (task, outcome) = match self.tasks.join_next_with_id().await? {
            Ok((task, outcome)) => (task, outcome),
            Err(stopped) => (
                stopped.id(),
                Err(SandboxError::HttpError("HTTP request failed".to_string())),
            ),
        };
        // By its task, never by its number, which may be another call's by now.
        let waited_on = self
            .in_flight
            .iter()
            .find_map(|(id, call)| (call.id() == task).then_some(*id));
        let outcome = outcome
            .map(|answer| self.within_the_budget(answer))
            .map_err(|error| cut_message(&error.to_string()));
        Some(match waited_on {
            Some(id) => {
                self.in_flight.remove(&id);
                CallEnd::ToAnswer(id, outcome)
            }
            None => CallEnd::GivenUp,
        })
    }

    /// Counts what `answer` brought back, if that was not done while it was read. A body that no
    /// longer fits is not kept: the step is told so, with the response's status and headers, as
    /// for one over its own limit.
    fn within_the_budget(&self, answer: HttpBridgeAnswer) -> HttpBridgeResponse {
        let HttpBridgeAnswer {
            mut response,
            is_counted,
        } = answer;
        if is_counted {
            return response;
        }
        let received = response.body.len();
        if received > self.budget.remaining_response_bytes() {
            response.body_failure = Some(BodyFailure::TooLarge { received });
        }
        let _ = self
            .budget
            .charge_response(received, response.body_failure.clone(), usize::MAX);
        if response.body_failure.is_some() {
            response.body = Vec::new();
        }
        response
    }

    /// The step is over: every call still being made is stopped, and is over when this returns.
    pub(super) async fn stop(&mut self) {
        self.in_flight.clear();
        self.tasks.shutdown().await;
    }
}

/// `message` cut to what an error may tell the step, or tell of it, with the note that says so.
pub(super) fn cut_message(message: &str) -> String {
    match message.char_indices().nth(MAX_ERROR_MESSAGE_CHARS) {
        Some((end, _)) => format!("{}{TRUNCATED_OUTPUT_MARKER}", &message[..end]),
        None => message.to_string(),
    }
}

/// What `request` measures: its URL, its body, and its headers and TLS settings together.
fn size_of(request: &HttpBridgeRequest) -> HttpCallSize {
    let headers = request
        .headers
        .iter()
        .map(|(name, value)| name.len().saturating_add(value.len()));
    HttpCallSize::WithBody {
        url: request.url.len(),
        data: request.body.as_ref().map_or(0, Vec::len),
        config: headers.fold(size_of_tls(&request.tls_options), usize::saturating_add),
    }
}

/// What a call's TLS settings measure. Every field is named, so one added to them is counted here.
fn size_of_tls(tls: &AgentTlsOptions) -> usize {
    let AgentTlsOptions {
        ca,
        cert,
        key,
        pfx,
        passphrase,
        ciphers,
        min_version,
        max_version,
        secure_protocol,
        honor_cipher_order: _,
        alpn_protocols,
        servername,
    } = tls;
    let certificates = ca.iter().flatten().chain(cert).chain(key);
    let names = [
        passphrase,
        ciphers,
        min_version,
        max_version,
        secure_protocol,
        servername,
    ];
    certificates
        .chain(names.into_iter().flatten())
        .map(String::len)
        .chain(alpn_protocols.iter().chain(pfx).map(Vec::len))
        .fold(0, usize::saturating_add)
}

/// How a name is looked up: the system's own way, which blocks its thread until it has an answer.
type Resolve = fn(&str, u16) -> std::io::Result<Vec<IpAddr>>;

fn system_resolve(host: &str, port: u16) -> std::io::Result<Vec<IpAddr>> {
    Ok((host, port)
        .to_socket_addrs()?
        .map(|address| address.ip())
        .collect())
}

/// The system's DNS, for one step's calls: at most [`MAX_LOOKUPS_AT_ONCE`] of its names at a time.
/// Nothing can stop a lookup that has begun, not even its call ending, and each holds a thread
/// that every step's calls share. So its place is free only once it is really over: a step that
/// starts and gives up calls to names nobody answers for takes no more threads than this.
#[derive(Debug)]
pub(super) struct StepDnsLookup {
    places: Arc<Semaphore>,
    resolve: Resolve,
}

impl StepDnsLookup {
    pub(super) fn new() -> Self {
        Self::resolving_with(system_resolve)
    }

    pub(super) fn resolving_with(resolve: Resolve) -> Self {
        Self {
            places: Arc::new(Semaphore::new(MAX_LOOKUPS_AT_ONCE)),
            resolve,
        }
    }
}

#[async_trait]
impl DnsLookup for StepDnsLookup {
    async fn lookup(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        let failed = |why: String| {
            SandboxError::HttpError(format!("DNS resolution failed for {host}: {why}"))
        };
        let place = Arc::clone(&self.places)
            .acquire_owned()
            .await
            .map_err(|error| failed(error.to_string()))?;
        let (resolve, name) = (self.resolve, host.to_string());
        let lookup = tokio::task::spawn_blocking(move || {
            let _place = place;
            resolve(&name, port)
        });
        match lookup.await {
            Ok(Ok(addresses)) => Ok(addresses),
            Ok(Err(error)) => Err(failed(error.to_string())),
            Err(error) => Err(failed(error.to_string())),
        }
    }
}
