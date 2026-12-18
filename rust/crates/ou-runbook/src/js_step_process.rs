//! A global Runner's JavaScript step, in a process of its own (Node's `JavaScriptSandbox`:
//! `SandboxProcess`, `SandboxWorker`, `SandboxProtocol`, `SandboxHttp`).
//!
//! A global Runner runs every project's JavaScript steps beside the AI code fixes it takes,
//! with its own key and, during a fix, a repository's token. Run in the Runner's own process,
//! the interpreter would be all that stood between a step and those. So each step of a global
//! Runner runs in a process started for it alone - the Runner's own binary, in its one-step mode
//! ([`RUN_JAVASCRIPT_STEP_FLAG`]) - with the same interpreter, limits and egress policy, and
//! around it:
//!
//! - none of the Runner's environment: the process gets a `PATH`, a language and the few host
//!   settings [`PASSED_THROUGH_ENVIRONMENT`] names (time zone, certificates), never the Runner's
//!   key or settings ([`sandbox_environment`]);
//! - none of its files: it starts in `/`, and, where the Runner may switch users (it runs as
//!   root), as a user of its own from [`SANDBOX_FIRST_UID`] on, which the kernel then keeps from
//!   the Runner's memory, signals and private files, and from every other step's;
//! - no network of its own to speak of: the interpreter's HTTP goes through the Runner on the
//!   step's channel, and the Runner makes each call through the SSRF guard with its own policy
//!   for the step, which the process is never told;
//! - a hard end: the process is killed when the step's time is up, plus
//!   [`SANDBOX_DEADLINE_GRACE`];
//! - bounded answers: one reply of at most [`MAX_SANDBOX_REPLY_BYTES`], HTTP calls within
//!   [`MAX_SANDBOX_HTTP_CALL_BYTES`] each and [`MAX_SANDBOX_HTTP_CHANNEL_BYTES`] in all, and at
//!   most [`SANDBOX_LOG_BYTES`] of anything else it prints, which only the Runner's log sees.
//!
//! A project's own Runner runs its JavaScript steps in its own process, as Node's did: they are
//! its project's own, as its Bash steps are.
//!
//! The channel is lines of JSON. The Runner writes the step's request on the process's standard
//! input, then one answer for each HTTP call; the process writes each call, and last its result,
//! on its standard output; its standard error is its log.

use crate::governance::RunnerJobResult;
use async_trait::async_trait;
use ou_http_kit::{SsrfPolicy, TrustRoots};
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, PinnedHttpBridge, SandboxError,
    SandboxOptions, SandboxRunner,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWriteExt as _, BufReader,
};
use tokio::sync::{mpsc, oneshot, Mutex};

/// The argument that starts the Runner's binary in its one-step mode.
pub const RUN_JAVASCRIPT_STEP_FLAG: &str = "--run-javascript-step";

/// How long past the step's time limit its process may live: the interpreter's own grace and
/// the process's start-up (`SANDBOX_DEADLINE_GRACE_MS`).
pub const SANDBOX_DEADLINE_GRACE: Duration = Duration::from_secs(15);

/// What else the step's process may print, kept for the Runner's own log (`SANDBOX_LOG_BYTES`).
pub const SANDBOX_LOG_BYTES: usize = 64 * 1024;

/// The step's `PATH` (`DEFAULT_SANDBOX_PATH`).
pub const DEFAULT_SANDBOX_PATH: &str =
    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Of the Runner's environment, only these reach the step's process, and only for what they
/// say about the host (`PASSED_THROUGH_ENVIRONMENT`).
pub const PASSED_THROUGH_ENVIRONMENT: [&str; 5] = [
    "NODE_ENV",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "TZ",
];

/// The request: the step's script and its run's inputs (`MAX_SANDBOX_REQUEST_BYTES`).
pub const MAX_SANDBOX_REQUEST_BYTES: usize = 16 * 1024 * 1024;

/// The reply: the step's output, cut to the Runner's output limit, and its error
/// (`MAX_SANDBOX_REPLY_BYTES`).
pub const MAX_SANDBOX_REPLY_BYTES: usize = 1024 * 1024;

/// One HTTP call, as a line: within what a run lets a call send, written again as JSON
/// (`MAX_SANDBOX_HTTP_CALL_BYTES`).
pub const MAX_SANDBOX_HTTP_CALL_BYTES: usize = 24 * 1024 * 1024;

/// Every HTTP call of one step together (`MAX_SANDBOX_HTTP_CHANNEL_BYTES`): a process that sends
/// more is not the step's, and is stopped.
pub const MAX_SANDBOX_HTTP_CHANNEL_BYTES: usize = 64 * 1024 * 1024;

/// One answer to an HTTP call, as the process reads it (`MAX_SANDBOX_HTTP_RESULT_BYTES`).
pub const MAX_SANDBOX_INPUT_LINE_BYTES: usize = 48 * 1024 * 1024;

/// The first user a step's process runs as where the Runner may switch users; each step running
/// at once has one of its own, [`SANDBOX_UIDS`] of them.
pub const SANDBOX_FIRST_UID: u32 = 61_000;

/// How many users the steps' processes take turns at.
pub const SANDBOX_UIDS: u32 = 1_000;

/// The step ran past its time limit (`STEP_RAN_OUT_OF_TIME_MESSAGE`).
pub const STEP_RAN_OUT_OF_TIME_MESSAGE: &str =
    "The JavaScript step ran past its time limit and was stopped.";

/// The step's process ended with no result (`STEP_ENDED_WITHOUT_RESULT_MESSAGE`).
pub const STEP_ENDED_WITHOUT_RESULT_MESSAGE: &str =
    "The JavaScript step's sandbox ended without a result";

/// The step's process sent more than a result may hold (`STEP_REPLY_TOO_LARGE_MESSAGE`).
pub const STEP_REPLY_TOO_LARGE_MESSAGE: &str =
    "The JavaScript step's sandbox sent more than a result may hold, so it was stopped.";

/// The step's process misused its channel (`STEP_HTTP_CHANNEL_MISUSED_MESSAGE`).
pub const STEP_HTTP_CHANNEL_MISUSED_MESSAGE: &str = "The JavaScript step's sandbox sent the Runner something other than its HTTP requests, or more of them than a step may send, so it was stopped.";

/// The Runner could not start the step as a user of its own (`STEP_NO_PRIVILEGE_MESSAGE`).
pub const STEP_NO_PRIVILEGE_MESSAGE: &str = "This global Runner could not start the JavaScript step as a user of its own (its container no longer lets it switch users), so the step was not run.";

/// What the Runner hands the step's process first.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepRequest {
    /// The step's script.
    pub script: String,
    /// Its run's inputs and trigger, as `args`.
    pub args: Value,
    /// Its time limit, in milliseconds.
    pub timeout_ms: u64,
    /// The memory it may hold.
    pub memory_limit_bytes: usize,
    /// The sentence a refusal of a private address ends with.
    pub private_network_hint: String,
}

/// What the step's process writes on its standard output.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum StepMessage {
    /// An HTTP call of the step's, for the Runner to make.
    Http {
        /// The call's number, which its answer carries.
        id: u64,
        /// The call.
        request: Box<HttpBridgeRequest>,
    },
    /// The step's result, as the Runner reports it.
    Result {
        /// Whether the step succeeded.
        success: bool,
        /// Its output.
        output: String,
        /// What it threw.
        error_message: Option<String>,
    },
}

/// The Runner's answer to an HTTP call.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpAnswer {
    /// The call's number.
    pub id: u64,
    /// The response, when the call was made.
    pub response: Option<HttpBridgeResponse>,
    /// Why it was not, in the guard's words.
    pub error: Option<String>,
}

/// The step's whole environment (`getSandboxEnvironment`): a `PATH`, a language, and the host
/// settings [`PASSED_THROUGH_ENVIRONMENT`] names that `base` holds - never the Runner's key, its
/// id, its server or any other setting of its own.
pub fn sandbox_environment(base: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut environment = BTreeMap::from([
        ("PATH".to_string(), DEFAULT_SANDBOX_PATH.to_string()),
        ("LANG".to_string(), "C.UTF-8".to_string()),
    ]);
    for name in PASSED_THROUGH_ENVIRONMENT {
        if let Some(value) = base.get(name).filter(|value| !value.is_empty()) {
            environment.insert(name.to_string(), value.clone());
        }
    }
    environment
}

/// Whether this process may run another as a user of its own: it runs as root.
pub fn may_switch_users() -> bool {
    std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0)
}

/// How the step's process is started.
#[derive(Debug, Clone)]
pub struct StepProcessCommand {
    /// The program: the Runner's own binary.
    pub program: PathBuf,
    /// Its arguments: the one-step mode's flag.
    pub args: Vec<String>,
    /// Whether each step's process runs as a user of its own.
    pub own_users: bool,
}

impl StepProcessCommand {
    /// The Runner's own binary in its one-step mode, as a user of its own where it may be.
    pub fn of_this_binary() -> std::io::Result<Self> {
        Ok(Self {
            program: std::env::current_exe()?,
            args: vec![RUN_JAVASCRIPT_STEP_FLAG.to_string()],
            own_users: may_switch_users(),
        })
    }
}

/// How one step's process ended (`ProcessEnd`).
#[derive(Debug, Default)]
struct ProcessEnd {
    no_privilege: bool,
    result: Option<RunnerJobResult>,
    reply_too_large: bool,
    channel_misused: bool,
    timed_out: bool,
    exit: Option<std::process::ExitStatus>,
    log: String,
}

/// The step's outcome from how its process ended (`toStepOutcome`).
fn step_outcome(end: ProcessEnd) -> RunnerJobResult {
    let failed = |message: String| RunnerJobResult {
        success: false,
        output: String::new(),
        exit_code: None,
        error_message: Some(message),
    };
    if end.no_privilege {
        return failed(STEP_NO_PRIVILEGE_MESSAGE.to_string());
    }
    if end.timed_out {
        return failed(STEP_RAN_OUT_OF_TIME_MESSAGE.to_string());
    }
    if end.reply_too_large {
        return failed(STEP_REPLY_TOO_LARGE_MESSAGE.to_string());
    }
    if end.channel_misused {
        return failed(STEP_HTTP_CHANNEL_MISUSED_MESSAGE.to_string());
    }
    if let Some(result) = end.result {
        return result;
    }
    let how = match end.exit {
        Some(status) => match status.code() {
            Some(code) => format!("exit code {code}"),
            None => "a signal".to_string(),
        },
        None => "exit code none".to_string(),
    };
    failed(format!("{STEP_ENDED_WITHOUT_RESULT_MESSAGE} ({how})."))
}

/// A global Runner's JavaScript steps, each in a process of its own (`runJavaScriptInOwnProcess`):
/// the step's HTTP made by this process through `policy`'s guard, trusting `trust_roots`.
#[derive(Debug, Clone)]
pub struct ProcessJsStepEvaluator {
    command: StepProcessCommand,
    trust_roots: TrustRoots,
    next_uid: Arc<AtomicU32>,
    deadline_grace: Duration,
}

impl ProcessJsStepEvaluator {
    /// An evaluator starting `command` for each step.
    pub fn new(command: StepProcessCommand, trust_roots: TrustRoots) -> Self {
        Self {
            command,
            trust_roots,
            next_uid: Arc::new(AtomicU32::new(0)),
            deadline_grace: SANDBOX_DEADLINE_GRACE,
        }
    }

    /// The same, its steps' HTTPS requests trusting what this process trusts.
    pub fn trusting_this_process(command: StepProcessCommand) -> Self {
        Self::new(command, TrustRoots::of_process())
    }

    /// The same, a step's process living `grace` past its time limit.
    pub fn with_deadline_grace(mut self, grace: Duration) -> Self {
        self.deadline_grace = grace;
        self
    }

    /// The user the next step's process runs as, taking turns among [`SANDBOX_UIDS`].
    fn next_user(&self) -> u32 {
        SANDBOX_FIRST_UID + self.next_uid.fetch_add(1, Ordering::Relaxed) % SANDBOX_UIDS
    }

    /// Runs one step in its own process and reports it as the Runner reports one.
    pub async fn run(
        &self,
        request: StepRequest,
        policy: SsrfPolicy,
        base_environment: &BTreeMap<String, String>,
    ) -> RunnerJobResult {
        let deadline =
            Duration::from_millis(request.timeout_ms).saturating_add(self.deadline_grace);
        let bridge: Arc<dyn HttpBridge> = Arc::new(
            PinnedHttpBridge::new(policy)
                .with_private_network_hint(request.private_network_hint.clone())
                .with_trust_roots(self.trust_roots.clone()),
        );
        let end = self
            .run_process(request, bridge, base_environment, deadline)
            .await;
        if !end.log.is_empty() {
            tracing::debug!(log = %end.log, "A JavaScript step's process wrote to its log.");
        }
        step_outcome(end)
    }

    async fn run_process(
        &self,
        request: StepRequest,
        bridge: Arc<dyn HttpBridge>,
        base_environment: &BTreeMap<String, String>,
        deadline: Duration,
    ) -> ProcessEnd {
        let mut command = std::process::Command::new(&self.command.program);
        command
            .args(&self.command.args)
            .env_clear()
            .envs(sandbox_environment(base_environment))
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if self.command.own_users {
            let uid = self.next_user();
            command.uid(uid).gid(uid);
        }
        let mut command = tokio::process::Command::from(command);
        command.kill_on_drop(true);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                return ProcessEnd {
                    no_privilege: self.command.own_users
                        && error.kind() == std::io::ErrorKind::PermissionDenied,
                    log: format!("Could not start the step's process: {error}"),
                    ..ProcessEnd::default()
                };
            }
        };
        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill().await;
            return ProcessEnd::default();
        };

        let Ok(mut first) = serde_json::to_vec(&request) else {
            let _ = child.kill().await;
            return ProcessEnd::default();
        };
        first.push(b'\n');
        let (answers_tx, mut answers_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let writer = tokio::spawn(async move {
            if stdin.write_all(&first).await.is_err() {
                return;
            }
            while let Some(line) = answers_rx.recv().await {
                if stdin.write_all(&line).await.is_err() {
                    return;
                }
            }
        });
        let log = tokio::spawn(read_bounded(stderr, SANDBOX_LOG_BYTES));

        let channel = read_channel(stdout, bridge, answers_tx);
        let mut end = ProcessEnd::default();
        match tokio::time::timeout(deadline, channel).await {
            Ok(read) => {
                end.result = read.result;
                end.reply_too_large = read.reply_too_large;
                end.channel_misused = read.misused;
            }
            Err(_) => end.timed_out = true,
        }
        if end.result.is_none() || end.timed_out || end.reply_too_large || end.channel_misused {
            let _ = child.start_kill();
        }
        end.exit = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .ok()
            .and_then(Result::ok);
        if end.exit.is_none() {
            let _ = child.kill().await;
        }
        writer.abort();
        end.log = tokio::time::timeout(Duration::from_secs(1), log)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        end
    }
}

/// What the Runner read of the step's channel.
#[derive(Debug, Default)]
struct ChannelRead {
    result: Option<RunnerJobResult>,
    reply_too_large: bool,
    misused: bool,
}

/// Reads the step's channel until its result, answering each HTTP call it makes through
/// `bridge`, one at a time in turn of arrival, each in its own task.
async fn read_channel(
    stdout: impl AsyncRead + Unpin,
    bridge: Arc<dyn HttpBridge>,
    answers: mpsc::UnboundedSender<Vec<u8>>,
) -> ChannelRead {
    let mut lines = BufReader::new(stdout);
    let mut read = ChannelRead::default();
    let mut channel_bytes = 0usize;
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut limited = (&mut lines).take((MAX_SANDBOX_HTTP_CALL_BYTES + 1) as u64);
        match limited.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => return read,
            Ok(_) => {}
        }
        if line.last() != Some(&b'\n') {
            read.misused = true;
            return read;
        }
        channel_bytes = channel_bytes.saturating_add(line.len());
        match serde_json::from_slice::<StepMessage>(&line) {
            Ok(StepMessage::Result {
                success,
                output,
                error_message,
            }) => {
                if line.len() > MAX_SANDBOX_REPLY_BYTES {
                    read.reply_too_large = true;
                    return read;
                }
                read.result = Some(RunnerJobResult {
                    success,
                    output,
                    exit_code: None,
                    error_message,
                });
                return read;
            }
            Ok(StepMessage::Http { id, request }) => {
                if channel_bytes > MAX_SANDBOX_HTTP_CHANNEL_BYTES {
                    read.misused = true;
                    return read;
                }
                let bridge = Arc::clone(&bridge);
                let answers = answers.clone();
                tokio::spawn(async move {
                    let answer = match bridge.execute(*request).await {
                        Ok(response) => HttpAnswer {
                            id,
                            response: Some(response),
                            error: None,
                        },
                        Err(error) => HttpAnswer {
                            id,
                            response: None,
                            error: Some(error.to_string()),
                        },
                    };
                    if let Ok(mut line) = serde_json::to_vec(&answer) {
                        line.push(b'\n');
                        let _ = answers.send(line);
                    }
                });
            }
            Err(_) => {
                read.misused = true;
                return read;
            }
        }
    }
}

/// Reads `stream` to its end, keeping at most `limit` bytes of it.
async fn read_bounded(mut stream: impl AsyncRead + Unpin, limit: usize) -> String {
    let mut kept = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let room = limit.saturating_sub(kept.len());
                kept.extend_from_slice(&buffer[..read.min(room)]);
            }
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

#[async_trait]
impl crate::runner_runtime::JsStepEvaluator for ProcessJsStepEvaluator {
    async fn evaluate(
        &self,
        script: &str,
        args: &Value,
        is_global_runner: bool,
        timeout: Duration,
    ) -> RunnerJobResult {
        let options = crate::runner_runtime::DefaultJsStepEvaluator::new(self.trust_roots.clone())
            .options(args, is_global_runner, timeout);
        let request = StepRequest {
            script: script.to_string(),
            args: args.clone(),
            timeout_ms: options.script_timeout_ms,
            memory_limit_bytes: options.memory_limit_bytes,
            private_network_hint: options.private_network_hint.clone(),
        };
        let environment = crate::runner_runtime::process_environment();
        self.run(request, options.http_policy, &environment).await
    }
}

impl ProcessJsStepEvaluator {
    /// Runs a global Runner's step in its own process, as [`Self::evaluate`] does, the process's
    /// environment made from `base_environment` rather than this process's.
    pub async fn evaluate_from_environment(
        &self,
        script: &str,
        args: &Value,
        timeout: Duration,
        base_environment: &BTreeMap<String, String>,
    ) -> RunnerJobResult {
        let options = crate::runner_runtime::DefaultJsStepEvaluator::new(self.trust_roots.clone())
            .options(args, true, timeout);
        let request = StepRequest {
            script: script.to_string(),
            args: args.clone(),
            timeout_ms: options.script_timeout_ms,
            memory_limit_bytes: options.memory_limit_bytes,
            private_network_hint: options.private_network_hint.clone(),
        };
        self.run(request, options.http_policy, base_environment)
            .await
    }
}

// ============================================================================
// The step's own process
// ============================================================================

/// The step's HTTP, made by the Runner (`SandboxHttp`'s other end): each call written on the
/// channel, and its answer read back.
#[derive(Debug)]
struct ChannelHttpBridge {
    next_id: AtomicU64,
    out: Arc<Mutex<tokio::io::Stdout>>,
    waiting: Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<HttpAnswer>>>>,
}

#[async_trait]
impl HttpBridge for ChannelHttpBridge {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        if let Ok(mut waiting) = self.waiting.lock() {
            waiting.insert(id, tx);
        }
        let mut line = serde_json::to_vec(&StepMessage::Http {
            id,
            request: Box::new(request),
        })
        .map_err(|error| SandboxError::HttpError(error.to_string()))?;
        line.push(b'\n');
        {
            let mut out = self.out.lock().await;
            out.write_all(&line)
                .await
                .map_err(|error| SandboxError::HttpError(error.to_string()))?;
            out.flush()
                .await
                .map_err(|error| SandboxError::HttpError(error.to_string()))?;
        }
        let answer = rx.await.map_err(|_| {
            SandboxError::HttpError("The Runner did not answer the request.".to_string())
        })?;
        match (answer.response, answer.error) {
            (Some(response), _) => Ok(response),
            (None, error) => Err(SandboxError::HttpError(
                error.unwrap_or_else(|| "The request failed.".to_string()),
            )),
        }
    }
}

/// The step's process (`SandboxWorker`): reads its request, runs the script with its HTTP made
/// by the Runner, and writes its result. Returns the process's exit code.
pub async fn run_step_process() -> i32 {
    let mut input = BufReader::new(tokio::io::stdin());
    let mut first = Vec::new();
    let read = (&mut input)
        .take((MAX_SANDBOX_REQUEST_BYTES + 1) as u64)
        .read_until(b'\n', &mut first)
        .await;
    if read.is_err() || first.last() != Some(&b'\n') {
        return 2;
    }
    let Ok(request) = serde_json::from_slice::<StepRequest>(&first) else {
        return 2;
    };

    let out = Arc::new(Mutex::new(tokio::io::stdout()));
    let waiting: Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<HttpAnswer>>>> =
        Arc::new(std::sync::Mutex::new(HashMap::new()));
    // The Runner's answers, each to the call it names.
    let answers = Arc::clone(&waiting);
    let reader = tokio::spawn(async move {
        let mut line = Vec::new();
        loop {
            line.clear();
            let mut limited = (&mut input).take((MAX_SANDBOX_INPUT_LINE_BYTES + 1) as u64);
            match limited.read_until(b'\n', &mut line).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let Ok(answer) = serde_json::from_slice::<HttpAnswer>(&line) else {
                return;
            };
            let sender = answers
                .lock()
                .ok()
                .and_then(|mut waiting| waiting.remove(&answer.id));
            if let Some(sender) = sender {
                let _ = sender.send(answer);
            }
        }
    });

    let bridge = Arc::new(ChannelHttpBridge {
        next_id: AtomicU64::new(0),
        out: Arc::clone(&out),
        waiting,
    });
    let options = SandboxOptions {
        args: request.args,
        script_timeout_ms: request.timeout_ms,
        fuel_limit: u64::MAX,
        memory_limit_bytes: request.memory_limit_bytes,
        http_policy: SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        },
        http_bridge: Some(bridge),
        private_network_hint: request.private_network_hint,
        ..SandboxOptions::default()
    };
    let result = SandboxRunner::new()
        .run_code(&request.script, options)
        .await;
    let outcome = crate::runner_runtime::javascript_step_outcome(result);
    reader.abort();
    let message = StepMessage::Result {
        success: outcome.success,
        output: outcome.output,
        error_message: outcome.error_message,
    };
    let Ok(mut line) = serde_json::to_vec(&message) else {
        return 2;
    };
    line.push(b'\n');
    let mut out = out.lock().await;
    if out.write_all(&line).await.is_err() || out.flush().await.is_err() {
        return 2;
    }
    0
}
