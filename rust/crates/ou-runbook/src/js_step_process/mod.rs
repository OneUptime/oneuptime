//! A global Runner's JavaScript step, in a process of its own (Node's `JavaScriptSandbox`:
//! `SandboxProcess`, `SandboxWorker`, `SandboxProtocol`, `SandboxHttp`).
//!
//! A global Runner runs every project's JavaScript steps beside the AI code fixes it takes,
//! with its own key and, during a fix, a repository's token. Run in the Runner's own process,
//! the interpreter would be all that stood between a step and those. So each step of a global
//! Runner runs in a process started for it alone - the Runner's own binary, in its one-step mode
//! ([`RUN_JAVASCRIPT_STEP_FLAG`]) - with the same interpreter, limits and egress policy, and
//! around it ([`crate::js_step_sandbox`] decides which of these the container allows, once):
//!
//! - a user of its own where the container allows it: the image's launcher
//!   (`ou_js_step_sandbox::launcher`) starts the process as a user no other running step holds,
//!   which the kernel then keeps from the Runner's environment, memory, signals and private
//!   files, the Runner's key among them, and from every other step's;
//! - no network where the kernel allows it: the image's no-network filter
//!   (`ou_js_step_sandbox::no_network`) lets the process open no socket, so it reaches nothing
//!   by itself. The interpreter's HTTP goes through the Runner on the step's channel instead, and
//!   the Runner makes each call through the SSRF guard with its own policy for the step, which
//!   the process is never told;
//! - none of the Runner's environment: the process gets a `PATH`, a language and the few host
//!   settings [`PASSED_THROUGH_ENVIRONMENT`] names (time zone, certificates), never the Runner's
//!   key or settings ([`sandbox_environment`]);
//! - none of its files: it starts in `/`; as a user of its own, it can also write no byte to a
//!   file and dump no core;
//! - a hard end: the process is killed when the step's time is up, plus
//!   [`SANDBOX_DEADLINE_GRACE`], and with it everything it started: as a user of its own, the
//!   launcher's end ends it and the launcher then kills whatever that user still runs; as the
//!   Runner's user, its process group is killed;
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
use crate::js_step_sandbox::{
    decide, inherited_descriptors, inherited_descriptors_detail, SandboxDecision,
    SandboxIdentityPool, StepSandboxPrograms,
};
use async_trait::async_trait;
use ou_http_kit::{SsrfPolicy, TrustRoots};
use ou_js_step_sandbox::exit;
use ou_sandbox::{
    AgentTlsOptions, HttpBridge, HttpBridgeRequest, HttpBridgeResponse, HttpBudgetTracker,
    HttpCallSize, PinnedHttpBridge, SandboxError, SandboxOptions, SandboxRunner,
    MAX_HTTP_RESPONSE_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{
    AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, BufReader,
};
use tokio::sync::{mpsc, oneshot, Mutex, OnceCell};
use tokio::task::AbortHandle;
use tokio::time::Instant;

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

/// The launcher could not start the step as a user of its own (`STEP_NO_PRIVILEGE_MESSAGE`).
pub const STEP_NO_PRIVILEGE_MESSAGE: &str = "This global Runner could not start the JavaScript step as a user of its own (its container no longer lets it switch users), so the step was not run.";

/// The filter could not keep the step off the network (`STEP_NO_NETWORK_FILTER_MESSAGE`).
pub const STEP_NO_NETWORK_FILTER_MESSAGE: &str = "This global Runner could not start the JavaScript step without a network (its container no longer lets it filter the step's system calls), so the step was not run.";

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

/// How a step's process is started: its program, and the programs that keep it apart.
#[derive(Debug, Clone)]
pub struct StepProcessCommand {
    /// The program: the Runner's own binary.
    pub program: PathBuf,
    /// Its arguments: the one-step mode's flag.
    pub args: Vec<String>,
    /// The launcher and the no-network filter, and the users the steps take turns at.
    pub sandbox: StepSandboxPrograms,
}

impl StepProcessCommand {
    /// The Runner's own binary in its one-step mode, kept apart by the programs the Runner's
    /// image installs, where they are.
    pub fn of_this_binary() -> std::io::Result<Self> {
        Ok(Self {
            program: std::env::current_exe()?,
            args: vec![RUN_JAVASCRIPT_STEP_FLAG.to_string()],
            sandbox: StepSandboxPrograms::of_image(),
        })
    }

    /// The program the step's process runs, and its arguments (`getSandboxProgram`): behind the
    /// no-network filter where the step gets no network. Through the launcher, it is what the
    /// launcher runs as the step's user.
    pub fn step_program(&self, decision: &SandboxDecision) -> Vec<OsString> {
        let mut program = Vec::new();
        if decision.no_network() {
            if let Some(filter) = &self.sandbox.no_network {
                program.push(filter.clone().into_os_string());
            }
        }
        program.push(self.program.clone().into_os_string());
        program.extend(self.args.iter().map(OsString::from));
        program
    }
}

/// How one step's process ended (`ProcessEnd`).
#[derive(Debug, Default)]
struct ProcessEnd {
    result: Option<RunnerJobResult>,
    reply_too_large: bool,
    channel_misused: bool,
    timed_out: bool,
    exit: Option<std::process::ExitStatus>,
    log: String,
}

/// A signal's name, as Node names the one that ended a process (`describeEnd`).
fn signal_name(signal: i32) -> String {
    let name = match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        6 => "SIGABRT",
        7 => "SIGBUS",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        15 => "SIGTERM",
        25 => "SIGXFSZ",
        31 => "SIGSYS",
        _ => return format!("signal {signal}"),
    };
    format!("signal {name}")
}

/// The step's outcome from how its process ended (`toStepOutcome`).
fn step_outcome(end: ProcessEnd) -> RunnerJobResult {
    if end.timed_out {
        return failed_step(STEP_RAN_OUT_OF_TIME_MESSAGE.to_string());
    }
    if end.reply_too_large {
        return failed_step(STEP_REPLY_TOO_LARGE_MESSAGE.to_string());
    }
    if end.channel_misused {
        return failed_step(STEP_HTTP_CHANNEL_MISUSED_MESSAGE.to_string());
    }
    if let Some(result) = end.result {
        return result;
    }
    let code = end.exit.and_then(|status| status.code());
    if code == Some(i32::from(exit::NO_PRIVILEGE)) {
        return failed_step(STEP_NO_PRIVILEGE_MESSAGE.to_string());
    }
    if code == Some(i32::from(exit::NO_FILTER)) {
        return failed_step(STEP_NO_NETWORK_FILTER_MESSAGE.to_string());
    }
    let how = match end.exit {
        Some(status) => match (status.code(), status.signal()) {
            (Some(code), _) => format!("exit code {code}"),
            (None, Some(signal)) => signal_name(signal),
            (None, None) => "exit code none".to_string(),
        },
        None => "exit code none".to_string(),
    };
    failed_step(format!("{STEP_ENDED_WITHOUT_RESULT_MESSAGE} ({how})."))
}

fn failed_step(message: String) -> RunnerJobResult {
    RunnerJobResult {
        success: false,
        output: String::new(),
        structured_output: None,
        exit_code: None,
        error_message: Some(message),
    }
}

/// What a global Runner decided once, and the users its steps take turns at.
#[derive(Debug)]
struct StepSandbox {
    decision: OnceCell<SandboxDecision>,
    identities: SandboxIdentityPool,
}

/// A global Runner's JavaScript steps, each in a process of its own (`runJavaScriptInOwnProcess`):
/// the step's HTTP made by this process through `policy`'s guard, trusting `trust_roots`.
#[derive(Debug, Clone)]
pub struct ProcessJsStepEvaluator {
    command: StepProcessCommand,
    trust_roots: TrustRoots,
    sandbox: Arc<StepSandbox>,
    deadline_grace: Duration,
}

/// How a step's process is started: through the launcher as `identity`, or by itself in a
/// process group of its own.
struct Launch {
    program: OsString,
    args: Vec<OsString>,
    identity: Option<u32>,
}

impl ProcessJsStepEvaluator {
    /// An evaluator starting `command` for each step.
    pub fn new(command: StepProcessCommand, trust_roots: TrustRoots) -> Self {
        let identities = SandboxIdentityPool::new(command.sandbox.identities.clone());
        Self {
            command,
            trust_roots,
            sandbox: Arc::new(StepSandbox {
                decision: OnceCell::new(),
                identities,
            }),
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

    /// How this Runner keeps its steps apart: decided at the first ask, with each program's own
    /// check, and said once in its log (`JavaScriptSandbox.getDecision`).
    pub async fn decision(&self) -> &SandboxDecision {
        self.sandbox
            .decision
            .get_or_init(|| async {
                let decision = decide(&self.command.sandbox).await;
                decision.log();
                decision
            })
            .await
    }

    /// Runs one step in its own process and reports it as the Runner reports one
    /// (`runSandboxedStep`).
    pub async fn run(
        &self,
        request: StepRequest,
        policy: SsrfPolicy,
        base_environment: &BTreeMap<String, String>,
    ) -> RunnerJobResult {
        let decision = self.decision().await;
        // A step's process runs beside its standard streams alone, so what this process would
        // hand down to it keeps it from running: said in words that say what to change, never
        // as a sandbox that ended without a result (#15699).
        let inherited = inherited_descriptors();
        if !inherited.is_empty() {
            return failed_step(format!(
                "This global Runner did not run the JavaScript step: {}",
                inherited_descriptors_detail(&inherited)
            ));
        }
        let program = self.command.step_program(decision);
        let launcher = self
            .command
            .sandbox
            .launcher
            .clone()
            .filter(|_| decision.own_user());
        let launch = match launcher {
            Some(launcher) => {
                let identity = match self.sandbox.identities.acquire() {
                    Ok(identity) => identity,
                    Err(message) => return failed_step(message.to_string()),
                };
                let mut args = vec![OsString::from("run"), OsString::from(identity.to_string())];
                args.extend(program);
                Launch {
                    program: launcher.into_os_string(),
                    args,
                    identity: Some(identity),
                }
            }
            None => {
                let mut program = program.into_iter();
                Launch {
                    program: program.next().unwrap_or_default(),
                    args: program.collect(),
                    identity: None,
                }
            }
        };

        let deadline =
            Duration::from_millis(request.timeout_ms).saturating_add(self.deadline_grace);
        let bridge: Arc<dyn HttpBridge> = Arc::new(
            PinnedHttpBridge::new(policy)
                .with_private_network_hint(request.private_network_hint.clone())
                .with_trust_roots(self.trust_roots.clone()),
        );
        // Given back, its user reaped, however the step ends: also if this future is dropped.
        let lease = launch.identity.map(|identity| IdentityLease {
            identity,
            sandbox: Arc::clone(&self.sandbox),
            launcher: self.command.sandbox.launcher.clone(),
            released: false,
        });
        let end = run_process(launch, request, bridge, base_environment, deadline).await;
        if let Some(lease) = lease {
            lease.release().await;
        }
        if !end.log.is_empty() {
            tracing::debug!(log = %end.log, "A JavaScript step's process wrote to its log.");
        }
        step_outcome(end)
    }
}

/// A step's user, held while its step runs, and given back by [`IdentityLease::release`], or,
/// if the step's future is dropped first, as it is dropped.
struct IdentityLease {
    identity: u32,
    sandbox: Arc<StepSandbox>,
    launcher: Option<PathBuf>,
    released: bool,
}

impl IdentityLease {
    async fn release(mut self) {
        self.released = true;
        release_identity(
            self.identity,
            Arc::clone(&self.sandbox),
            self.launcher.take(),
        )
        .await;
    }
}

impl Drop for IdentityLease {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(release_identity(
                self.identity,
                Arc::clone(&self.sandbox),
                self.launcher.take(),
            ));
        }
    }
}

/// The step that ran as `identity` is over: whatever its user left running is killed, and the
/// number goes back only once nothing of it is alive (`SandboxIdentityPool.release`).
async fn release_identity(identity: u32, sandbox: Arc<StepSandbox>, launcher: Option<PathBuf>) {
    if let Some(launcher) = launcher {
        let reaped = tokio::process::Command::new(launcher)
            .arg("reap")
            .arg(identity.to_string())
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .status();
        match tokio::time::timeout(crate::js_step_sandbox::CHECK_TIMEOUT, reaped).await {
            Ok(Ok(status)) if status.success() => {}
            Ok(Ok(status)) => tracing::warn!(
                "The JavaScript sandbox launcher could not clear user {identity} after a step ({}).",
                status.code().map_or_else(
                    || "it did not finish".to_string(),
                    |code| format!("exit code {code}")
                )
            ),
            Ok(Err(error)) => tracing::warn!(
                "The JavaScript sandbox launcher could not clear user {identity} after a step ({error})."
            ),
            Err(_) => tracing::warn!(
                "The JavaScript sandbox launcher could not clear user {identity} after a step (it did not finish)."
            ),
        }
    }
    let still_alive = tokio::task::spawn_blocking(move || {
        ou_js_step_sandbox::identity::has_live_process_of_user(identity)
    })
    .await
    .unwrap_or(true);
    if still_alive {
        tracing::warn!(
            "A JavaScript step's user ({identity}) still has a process after the step ended, so no other step will run as it."
        );
    }
    sandbox.identities.finish(identity, still_alive);
}

/// Starts one step's process and waits for it to end, however it ends: a result, an exit
/// without one, a result too large, a misused channel, or its deadline. While it runs, this
/// process makes its HTTP calls (`runProcess`).
async fn run_process(
    launch: Launch,
    request: StepRequest,
    bridge: Arc<dyn HttpBridge>,
    base_environment: &BTreeMap<String, String>,
    deadline: Duration,
) -> ProcessEnd {
    let own_group = launch.identity.is_none();
    let mut command = std::process::Command::new(&launch.program);
    command
        .args(&launch.args)
        .env_clear()
        .envs(sandbox_environment(base_environment))
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // As the Runner's user, a process group of its own, which is killed whole: what the step
    // started goes with it. Through the launcher, the launcher's end ends the step, and its
    // `reap` whatever the step's user started.
    if own_group {
        command.process_group(0);
    }
    let mut command = tokio::process::Command::from(command);
    command.kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return ProcessEnd {
                log: format!("Could not start the step's process: {error}"),
                ..ProcessEnd::default()
            };
        }
    };
    let group = child
        .id()
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(rustix::process::Pid::from_raw)
        .filter(|_| own_group);
    let kill_group = || {
        if let Some(group) = group {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
    };
    let (Some(mut stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        kill_group();
        let _ = child.kill().await;
        return ProcessEnd::default();
    };

    let Ok(mut first) = serde_json::to_vec(&request) else {
        kill_group();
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

    let step_deadline = Instant::now() + deadline;
    let max_http_timeout_ms = request.timeout_ms.max(1);
    let http_channel =
        ParentHttpChannel::new(bridge, answers_tx, max_http_timeout_ms, step_deadline);
    let channel = read_channel(stdout, &http_channel);
    let mut end = ProcessEnd::default();
    match tokio::time::timeout(deadline, channel).await {
        Ok(read) => {
            end.result = read.result;
            end.reply_too_large = read.reply_too_large;
            end.channel_misused = read.misused;
        }
        Err(_) => end.timed_out = true,
    }
    // Abort every in-flight HTTP task immediately on exit, timeout, or channel misuse (`A5-T6-02`).
    http_channel.close();
    if end.result.is_none() || end.timed_out || end.reply_too_large || end.channel_misused {
        kill_group();
        let _ = child.start_kill();
    }
    end.exit = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .ok()
        .and_then(Result::ok);
    if end.exit.is_none() {
        kill_group();
        let _ = child.kill().await;
    }
    // Whatever the group still holds goes with it.
    kill_group();
    writer.abort();
    end.log = tokio::time::timeout(Duration::from_secs(1), log)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
    end
}

/// What the Runner read of the step's channel.
#[derive(Debug, Default)]
struct ChannelRead {
    result: Option<RunnerJobResult>,
    reply_too_large: bool,
    misused: bool,
}

#[derive(Default)]
struct InFlightTasks {
    closed: bool,
    handles: HashMap<u64, Option<AbortHandle>>,
}

/// RAII cleanup that removes `id` from `InFlightTasks` when a spawned HTTP task finishes
/// or is aborted.
struct InFlightTaskGuard {
    id: u64,
    in_flight: Arc<std::sync::Mutex<InFlightTasks>>,
}

impl Drop for InFlightTaskGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.in_flight.lock() {
            state.handles.remove(&self.id);
        }
    }
}

/// Parent-side HTTP channel controller enforcing `HttpBudgetTracker` limits,
/// `MAX_PENDING_HTTP_REQUESTS` concurrency cap, duplicate-`id` misuse detection,
/// timeout/response-size clamping, and cancellation of all in-flight tasks on drop/close
/// (`SandboxHttpChannel`, `A5-T6-02`).
struct ParentHttpChannel {
    bridge: Arc<dyn HttpBridge>,
    answers: mpsc::UnboundedSender<Vec<u8>>,
    budget: Arc<HttpBudgetTracker>,
    in_flight: Arc<std::sync::Mutex<InFlightTasks>>,
    max_http_timeout_ms: u64,
    step_deadline: Instant,
}

impl ParentHttpChannel {
    fn new(
        bridge: Arc<dyn HttpBridge>,
        answers: mpsc::UnboundedSender<Vec<u8>>,
        max_http_timeout_ms: u64,
        step_deadline: Instant,
    ) -> Self {
        Self::with_budget(
            bridge,
            answers,
            Arc::new(HttpBudgetTracker::default()),
            max_http_timeout_ms,
            step_deadline,
        )
    }

    fn with_budget(
        bridge: Arc<dyn HttpBridge>,
        answers: mpsc::UnboundedSender<Vec<u8>>,
        budget: Arc<HttpBudgetTracker>,
        max_http_timeout_ms: u64,
        step_deadline: Instant,
    ) -> Self {
        Self {
            bridge,
            answers,
            budget,
            in_flight: Arc::new(std::sync::Mutex::new(InFlightTasks::default())),
            max_http_timeout_ms: max_http_timeout_ms.max(1),
            step_deadline,
        }
    }

    fn send_answer(&self, answer: &HttpAnswer) {
        let is_closed = self.in_flight.lock().map_or(true, |state| state.closed);
        if is_closed {
            return;
        }
        if let Ok(mut line) = serde_json::to_vec(answer) {
            line.push(b'\n');
            let _ = self.answers.send(line);
        }
    }

    /// Handles one `StepMessage::Http`. Returns `false` when the child misused the channel
    /// (duplicate in-flight `id`), signalling the caller to stop and kill the child.
    fn dispatch(&self, id: u64, mut request: Box<HttpBridgeRequest>) -> bool {
        {
            let Ok(mut state) = self.in_flight.lock() else {
                return false;
            };
            if state.closed {
                return true;
            }
            if state.handles.contains_key(&id) {
                return false;
            }
            // Reserve the ID slot atomically before spawning so another frame with the same ID
            // arriving immediately is detected as duplicate-id channel misuse.
            state.handles.insert(id, None);
        }

        let call_size = HttpCallSize::WithBody {
            url: request.url.len(),
            data: request.body.as_ref().map_or(0, Vec::len),
            config: request_config_bytes(&request),
        };
        let budget_guard = match self.budget.reserve_request(call_size) {
            Ok(guard) => guard,
            Err(error) => {
                if let Ok(mut state) = self.in_flight.lock() {
                    state.handles.remove(&id);
                }
                self.send_answer(&HttpAnswer {
                    id,
                    response: None,
                    error: Some(error.to_string()),
                });
                return true;
            }
        };

        let remaining_response_bytes = self.budget.remaining_response_bytes();
        if remaining_response_bytes == 0 {
            drop(budget_guard);
            if let Ok(mut state) = self.in_flight.lock() {
                state.handles.remove(&id);
            }
            self.send_answer(&HttpAnswer {
                id,
                response: None,
                error: Some("Remote response exceeded the allowed cumulative size.".to_string()),
            });
            return true;
        }

        let remaining_deadline_ms = self
            .step_deadline
            .saturating_duration_since(Instant::now())
            .as_millis();
        if remaining_deadline_ms == 0 {
            drop(budget_guard);
            if let Ok(mut state) = self.in_flight.lock() {
                state.handles.remove(&id);
            }
            self.send_answer(&HttpAnswer {
                id,
                response: None,
                error: Some(STEP_RAN_OUT_OF_TIME_MESSAGE.to_string()),
            });
            return true;
        }

        let remaining_deadline_u64 = u64::try_from(remaining_deadline_ms).unwrap_or(u64::MAX);
        let max_timeout_ms = self.max_http_timeout_ms.min(remaining_deadline_u64).max(1);
        let clamped_timeout_ms = request.timeout_ms.clamp(1, max_timeout_ms);
        let clamped_max_response_bytes = request
            .max_response_bytes
            .min(remaining_response_bytes)
            .min(MAX_HTTP_RESPONSE_BYTES);
        request.timeout_ms = clamped_timeout_ms;
        request.max_response_bytes = clamped_max_response_bytes;

        let bridge = Arc::clone(&self.bridge);
        let answers = self.answers.clone();
        let budget = Arc::clone(&self.budget);
        let in_flight = Arc::clone(&self.in_flight);

        let task_handle = tokio::spawn(async move {
            let _budget_guard = budget_guard;
            let _slot_guard = InFlightTaskGuard {
                id,
                in_flight: Arc::clone(&in_flight),
            };
            let exec = tokio::time::timeout(
                Duration::from_millis(clamped_timeout_ms),
                bridge.execute(*request),
            )
            .await;
            let answer = match exec {
                Ok(Ok(mut response)) => {
                    let refusal = budget.charge_response(
                        response.body.len(),
                        response.body_failure.clone(),
                        clamped_max_response_bytes,
                    );
                    if response.body_failure.is_some() {
                        // Never transmit partial/oversized body bytes alongside a body failure.
                        response.body.clear();
                        HttpAnswer {
                            id,
                            response: Some(response),
                            error: None,
                        }
                    } else if let Some(refusal) = refusal {
                        response.body.clear();
                        HttpAnswer {
                            id,
                            response: None,
                            error: Some(refusal.into_owned()),
                        }
                    } else {
                        HttpAnswer {
                            id,
                            response: Some(response),
                            error: None,
                        }
                    }
                }
                Ok(Err(error)) => HttpAnswer {
                    id,
                    response: None,
                    error: Some(error.to_string()),
                },
                Err(_) => HttpAnswer {
                    id,
                    response: None,
                    error: Some(format!("timeout of {clamped_timeout_ms}ms exceeded")),
                },
            };

            let closed = in_flight.lock().map_or(true, |state| state.closed);
            if !closed {
                if let Ok(mut line) = serde_json::to_vec(&answer) {
                    line.push(b'\n');
                    let _ = answers.send(line);
                }
            }
        });

        let abort_handle = task_handle.abort_handle();
        if let Ok(mut state) = self.in_flight.lock() {
            if state.closed {
                abort_handle.abort();
            } else if let Some(slot) = state.handles.get_mut(&id) {
                *slot = Some(abort_handle);
            }
        } else {
            abort_handle.abort();
        }
        true
    }

    /// Aborts every in-flight HTTP task and stops further answers (`SandboxHttpChannel.close`).
    fn close(&self) {
        if let Ok(mut state) = self.in_flight.lock() {
            state.closed = true;
            for (_, maybe_handle) in state.handles.drain() {
                if let Some(handle) = maybe_handle {
                    handle.abort();
                }
            }
        }
    }
}

impl Drop for ParentHttpChannel {
    fn drop(&mut self) {
        self.close();
    }
}

/// Computes parent-side header + TLS config bytes for `HttpBudgetTracker::reserve_request`.
fn request_config_bytes(request: &HttpBridgeRequest) -> usize {
    let header_bytes = request.headers.iter().fold(0usize, |acc, (k, v)| {
        acc.saturating_add(k.len()).saturating_add(v.len())
    });
    header_bytes.saturating_add(tls_options_bytes(&request.tls_options))
}

fn tls_options_bytes(tls: &AgentTlsOptions) -> usize {
    let mut total = 0usize;
    if let Some(ref cas) = tls.ca {
        for pem in cas {
            total = total.saturating_add(pem.len());
        }
    }
    for pem in &tls.cert {
        total = total.saturating_add(pem.len());
    }
    for pem in &tls.key {
        total = total.saturating_add(pem.len());
    }
    if let Some(ref pfx) = tls.pfx {
        total = total.saturating_add(pfx.len());
    }
    for s in [
        tls.passphrase.as_deref(),
        tls.ciphers.as_deref(),
        tls.min_version.as_deref(),
        tls.max_version.as_deref(),
        tls.secure_protocol.as_deref(),
        tls.servername.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        total = total.saturating_add(s.len());
    }
    for proto in &tls.alpn_protocols {
        total = total.saturating_add(proto.len());
    }
    total
}

/// Reads the step's channel until its result, answering each HTTP call it makes through
/// `http_channel` under parent-side budget, concurrency, duplicate-id, and cancellation controls.
async fn read_channel(
    stdout: impl AsyncRead + Unpin,
    http_channel: &ParentHttpChannel,
) -> ChannelRead {
    let mut lines = BufReader::new(stdout);
    let mut read = ChannelRead::default();
    let mut channel_bytes = 0usize;
    let mut line = Vec::new();
    loop {
        line.clear();
        let mut limited = (&mut lines).take((MAX_SANDBOX_HTTP_CALL_BYTES + 1) as u64);
        match limited.read_until(b'\n', &mut line).await {
            Ok(0) | Err(_) => {
                http_channel.close();
                return read;
            }
            Ok(_) => {}
        }
        if line.last() != Some(&b'\n') {
            read.misused = true;
            http_channel.close();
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
                } else {
                    read.result = Some(RunnerJobResult {
                        success,
                        output,
                        structured_output: None,
                        exit_code: None,
                        error_message,
                    });
                }
                http_channel.close();
                return read;
            }
            Ok(StepMessage::Http { id, request }) => {
                if channel_bytes > MAX_SANDBOX_HTTP_CHANNEL_BYTES
                    || !http_channel.dispatch(id, request)
                {
                    read.misused = true;
                    http_channel.close();
                    return read;
                }
            }
            Err(_) => {
                read.misused = true;
                http_channel.close();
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

    async fn sandbox_report(&self) -> Option<Value> {
        Some(self.decision().await.report())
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
struct ChannelHttpBridge<W> {
    next_id: AtomicU64,
    out: Arc<Mutex<W>>,
    waiting: Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<HttpAnswer>>>>,
}

#[async_trait]
impl<W: AsyncWrite + Unpin + Send + std::fmt::Debug + 'static> HttpBridge for ChannelHttpBridge<W> {
    /// The Runner makes the step's requests: the step's process opens no socket.
    fn opens_sockets(&self) -> bool {
        false
    }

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
    run_step_process_io(tokio::io::stdin(), tokio::io::stdout()).await
}

async fn run_step_process_io<R, W>(raw_input: R, raw_output: W) -> i32
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + std::fmt::Debug + 'static,
{
    let mut input = BufReader::new(raw_input);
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

    let out = Arc::new(Mutex::new(raw_output));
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

#[cfg(test)]
mod tests;
