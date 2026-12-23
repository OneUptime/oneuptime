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
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, PinnedHttpBridge, SandboxError,
    SandboxOptions, SandboxRunner,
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
                    structured_output: None,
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
mod tests {
    use super::*;
    use crate::js_step_sandbox::{
        call_check, decide, CheckAnswer, SandboxDecision, StepNetwork, StepNetworkReason, StepUser,
        StepUserReason,
    };
    use crate::runner_runtime::JsStepEvaluator as _;
    use ou_sandbox::AgentTlsOptions;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt as _;
    use tempfile::TempDir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[derive(Debug)]
    struct ScriptedBridge {
        fail: bool,
    }

    #[async_trait]
    impl HttpBridge for ScriptedBridge {
        async fn execute(
            &self,
            request: HttpBridgeRequest,
        ) -> Result<HttpBridgeResponse, SandboxError> {
            if self.fail {
                return Err(SandboxError::HttpError("blocked by policy".to_string()));
            }
            Ok(HttpBridgeResponse {
                status: 200,
                status_text: "OK".to_string(),
                headers: vec![("content-type".to_string(), "application/json".to_string())],
                body: format!(r#"{{"url":"{}"}}"#, request.url).into_bytes(),
                body_failure: None,
            })
        }
    }

    #[test]
    fn sandbox_environment_signal_names_and_step_outcomes_cover_every_branch() {
        let base = BTreeMap::from([
            ("TZ".to_string(), "UTC".to_string()),
            ("NODE_ENV".to_string(), "production".to_string()),
            ("SSL_CERT_FILE".to_string(), String::new()),
            ("ONEUPTIME_RUNNER_KEY".to_string(), "secret-key".to_string()),
        ]);
        let env = sandbox_environment(&base);
        assert_eq!(env.get("TZ").map(String::as_str), Some("UTC"));
        assert_eq!(env.get("NODE_ENV").map(String::as_str), Some("production"));
        assert!(!env.contains_key("SSL_CERT_FILE"));
        assert!(!env.contains_key("ONEUPTIME_RUNNER_KEY"));
        assert_eq!(
            env.get("PATH").map(String::as_str),
            Some(DEFAULT_SANDBOX_PATH)
        );
        assert_eq!(env.get("LANG").map(String::as_str), Some("C.UTF-8"));

        for (sig, expected) in [
            (1, "signal SIGHUP"),
            (2, "signal SIGINT"),
            (3, "signal SIGQUIT"),
            (4, "signal SIGILL"),
            (6, "signal SIGABRT"),
            (7, "signal SIGBUS"),
            (8, "signal SIGFPE"),
            (9, "signal SIGKILL"),
            (11, "signal SIGSEGV"),
            (13, "signal SIGPIPE"),
            (15, "signal SIGTERM"),
            (25, "signal SIGXFSZ"),
            (31, "signal SIGSYS"),
            (99, "signal 99"),
        ] {
            assert_eq!(signal_name(sig), expected);
        }

        assert_eq!(
            step_outcome(ProcessEnd {
                timed_out: true,
                ..ProcessEnd::default()
            })
            .error_message
            .as_deref(),
            Some(STEP_RAN_OUT_OF_TIME_MESSAGE)
        );
        assert_eq!(
            step_outcome(ProcessEnd {
                reply_too_large: true,
                ..ProcessEnd::default()
            })
            .error_message
            .as_deref(),
            Some(STEP_REPLY_TOO_LARGE_MESSAGE)
        );
        assert_eq!(
            step_outcome(ProcessEnd {
                channel_misused: true,
                ..ProcessEnd::default()
            })
            .error_message
            .as_deref(),
            Some(STEP_HTTP_CHANNEL_MISUSED_MESSAGE)
        );
        assert!(
            step_outcome(ProcessEnd {
                result: Some(RunnerJobResult {
                    success: true,
                    output: "ok".to_string(),
                    structured_output: None,
                    exit_code: None,
                    error_message: None,
                }),
                ..ProcessEnd::default()
            })
            .success
        );
        assert_eq!(
            step_outcome(ProcessEnd {
                exit: Some(std::process::ExitStatus::from_raw(
                    i32::from(exit::NO_PRIVILEGE) << 8
                )),
                ..ProcessEnd::default()
            })
            .error_message
            .as_deref(),
            Some(STEP_NO_PRIVILEGE_MESSAGE)
        );
        assert_eq!(
            step_outcome(ProcessEnd {
                exit: Some(std::process::ExitStatus::from_raw(
                    i32::from(exit::NO_FILTER) << 8
                )),
                ..ProcessEnd::default()
            })
            .error_message
            .as_deref(),
            Some(STEP_NO_NETWORK_FILTER_MESSAGE)
        );
        assert!(step_outcome(ProcessEnd {
            exit: Some(std::process::ExitStatus::from_raw(42 << 8)),
            ..ProcessEnd::default()
        })
        .error_message
        .is_some_and(|m| m.contains("exit code 42")));
        assert!(step_outcome(ProcessEnd {
            exit: Some(std::process::ExitStatus::from_raw(9)),
            ..ProcessEnd::default()
        })
        .error_message
        .is_some_and(|m| m.contains("signal SIGKILL")));
        assert!(step_outcome(ProcessEnd::default())
            .error_message
            .is_some_and(|m| m.contains("exit code none")));

        let cmd = StepProcessCommand {
            program: PathBuf::from("/usr/bin/runner"),
            args: vec![RUN_JAVASCRIPT_STEP_FLAG.to_string()],
            sandbox: StepSandboxPrograms {
                launcher: Some(PathBuf::from("/usr/bin/launcher")),
                no_network: Some(PathBuf::from("/usr/bin/no-net")),
                identities: 60000..=60010,
            },
        };
        let dec_none = SandboxDecision {
            user: StepUser::RunnerUser {
                reason: StepUserReason::NotInstalled,
                detail: "none".to_string(),
            },
            network: StepNetwork::Shared {
                reason: StepNetworkReason::NotInstalled,
                detail: "none".to_string(),
            },
            inherited_descriptors: Vec::new(),
        };
        assert_eq!(cmd.step_program(&dec_none).len(), 2);
        let dec_no_net = SandboxDecision {
            user: StepUser::OwnUser,
            network: StepNetwork::None,
            inherited_descriptors: Vec::new(),
        };
        assert_eq!(cmd.step_program(&dec_no_net).len(), 3);
        assert!(StepProcessCommand::of_this_binary().is_ok());
    }

    #[tokio::test]
    async fn read_channel_read_bounded_and_step_process_io_roundtrip_http_and_errors() -> TestResult
    {
        // read_bounded truncation
        let bounded = read_bounded(std::io::Cursor::new(b"abcdefghij".to_vec()), 4).await;
        assert_eq!(bounded, "abcd");

        // read_channel: HTTP ok + HTTP err + Result
        let http_req = HttpBridgeRequest {
            method: "GET".to_string(),
            url: "https://example.test/data".to_string(),
            headers: BTreeMap::new(),
            body: None,
            timeout_ms: 5_000,
            max_response_bytes: 1024 * 1024,
            reject_unauthorized: true,
            tls_options: AgentTlsOptions::default(),
        };
        let mut wire = Vec::new();
        wire.extend(serde_json::to_vec(&StepMessage::Http {
            id: 7,
            request: Box::new(http_req.clone()),
        })?);
        wire.push(b'\n');
        wire.extend(serde_json::to_vec(&StepMessage::Result {
            success: true,
            output: "done".to_string(),
            error_message: None,
        })?);
        wire.push(b'\n');

        let (tx, mut rx) = mpsc::unbounded_channel();
        let read = read_channel(
            std::io::Cursor::new(wire.clone()),
            Arc::new(ScriptedBridge { fail: false }),
            tx,
        )
        .await;
        assert!(read.result.is_some_and(|r| r.success && r.output == "done"));
        let ans_bytes = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await?
            .ok_or("missing http answer")?;
        let ans: HttpAnswer = serde_json::from_slice(&ans_bytes)?;
        assert_eq!(ans.id, 7);
        assert!(ans.response.is_some());

        // Failing bridge answer
        let (tx_err, mut rx_err) = mpsc::unbounded_channel();
        let _ = read_channel(
            std::io::Cursor::new(wire),
            Arc::new(ScriptedBridge { fail: true }),
            tx_err,
        )
        .await;
        let err_bytes = tokio::time::timeout(Duration::from_secs(2), rx_err.recv())
            .await?
            .ok_or("missing err answer")?;
        let err_ans: HttpAnswer = serde_json::from_slice(&err_bytes)?;
        assert!(err_ans.error.is_some());

        // Misused channel: invalid JSON, missing newline, reply too large
        let (tx_m, _) = mpsc::unbounded_channel();
        assert!(
            read_channel(
                std::io::Cursor::new(b"not-json\n".to_vec()),
                Arc::new(ScriptedBridge { fail: false }),
                tx_m.clone(),
            )
            .await
            .misused
        );
        assert!(
            read_channel(
                std::io::Cursor::new(b"no-newline".to_vec()),
                Arc::new(ScriptedBridge { fail: false }),
                tx_m.clone(),
            )
            .await
            .misused
        );
        let huge_reply = serde_json::to_vec(&StepMessage::Result {
            success: true,
            output: "x".repeat(MAX_SANDBOX_REPLY_BYTES + 128),
            error_message: None,
        })?;
        let mut huge_wire = huge_reply;
        huge_wire.push(b'\n');
        assert!(
            read_channel(
                std::io::Cursor::new(huge_wire),
                Arc::new(ScriptedBridge { fail: false }),
                tx_m,
            )
            .await
            .reply_too_large
        );

        // Full in-process `run_step_process_io` + `read_channel` over tokio::io::duplex!
        // 1. Invalid inputs to run_step_process_io -> exit code 2
        assert_eq!(
            run_step_process_io(std::io::Cursor::new(Vec::new()), Vec::new()).await,
            2
        );
        assert_eq!(
            run_step_process_io(std::io::Cursor::new(b"not-json\n".to_vec()), Vec::new()).await,
            2
        );

        // 2. Live script executing JS + making an HTTP call over ChannelHttpBridge!
        let (mut runner_to_step_w, step_stdin) = tokio::io::duplex(64 * 1024);
        let (step_stdout, runner_from_step_r) = tokio::io::duplex(64 * 1024);
        let req = StepRequest {
            script: r#"
                const res = await axios.get("https://example.test/ping");
                console.log("got:" + res.status);
                return res.data;
            "#
            .to_string(),
            args: json!({ "k": 1 }),
            timeout_ms: 5_000,
            memory_limit_bytes: 32 * 1024 * 1024,
            private_network_hint: "private".to_string(),
        };
        let mut req_bytes = serde_json::to_vec(&req)?;
        req_bytes.push(b'\n');
        runner_to_step_w.write_all(&req_bytes).await?;

        let (ans_tx, mut ans_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let fwd = tokio::spawn(async move {
            while let Some(line) = ans_rx.recv().await {
                if runner_to_step_w.write_all(&line).await.is_err() {
                    break;
                }
            }
        });
        let step_task = tokio::spawn(run_step_process_io(step_stdin, step_stdout));
        let channel_res = read_channel(
            runner_from_step_r,
            Arc::new(ScriptedBridge { fail: false }),
            ans_tx,
        )
        .await;
        fwd.abort();
        let exit_code = step_task.await?;
        assert_eq!(exit_code, 0);
        assert!(channel_res
            .result
            .as_ref()
            .is_some_and(|r| r.success && r.output.contains("got:200")));

        // 3. Direct ChannelHttpBridge error path when runner drops answer channel
        let (dummy_w, _dummy_r) = tokio::io::duplex(4096);
        let bridge_drop = ChannelHttpBridge {
            next_id: AtomicU64::new(0),
            out: Arc::new(Mutex::new(dummy_w)),
            waiting: Arc::new(std::sync::Mutex::new(HashMap::new())),
        };
        assert!(!bridge_drop.opens_sockets());
        // Spawn a task that clears `waiting` so rx returns RecvError
        let w_ref = Arc::clone(&bridge_drop.waiting);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if let Ok(mut g) = w_ref.lock() {
                g.clear();
            }
        });
        assert!(bridge_drop.execute(http_req).await.is_err());

        Ok(())
    }

    #[tokio::test]
    async fn run_process_and_evaluator_cover_spawn_ok_timeout_stderr_and_release_identity(
    ) -> TestResult {
        let base_env = BTreeMap::new();
        let bridge: Arc<dyn HttpBridge> = Arc::new(ScriptedBridge { fail: false });
        let sample_req = StepRequest {
            script: "return 1;".to_string(),
            args: json!({}),
            timeout_ms: 2_000,
            memory_limit_bytes: 16 * 1024 * 1024,
            private_network_hint: String::new(),
        };

        // 1. Non-existent binary -> spawn error
        let missing = run_process(
            Launch {
                program: OsString::from("/nonexistent-ou-step-bin-xyz"),
                args: Vec::new(),
                identity: None,
            },
            sample_req.clone(),
            Arc::clone(&bridge),
            &base_env,
            Duration::from_secs(2),
        )
        .await;
        assert!(missing.log.contains("Could not start"));

        // 2. Shell script reading request, writing stderr + Result JSON
        let ok_end = run_process(
            Launch {
                program: OsString::from("/bin/sh"),
                args: vec![
                    OsString::from("-c"),
                    OsString::from(
                        r#"read _req; echo "step-stderr" >&2; printf '{"kind":"result","success":true,"output":"shell-ok","errorMessage":null}\n'"#,
                    ),
                ],
                identity: None,
            },
            sample_req.clone(),
            Arc::clone(&bridge),
            &base_env,
            Duration::from_secs(5),
        )
        .await;
        assert!(ok_end
            .result
            .is_some_and(|r| r.success && r.output == "shell-ok"));
        assert!(ok_end.log.contains("step-stderr"));

        // 3. Process exiting without result (code 7)
        let early_end = run_process(
            Launch {
                program: OsString::from("/bin/sh"),
                args: vec![OsString::from("-c"), OsString::from("exit 7")],
                identity: None,
            },
            sample_req.clone(),
            Arc::clone(&bridge),
            &base_env,
            Duration::from_secs(5),
        )
        .await;
        assert!(early_end.result.is_none());
        assert_eq!(early_end.exit.and_then(|s| s.code()), Some(7));

        // 4. Process exceeding deadline -> timed_out + process group killed
        let slow_end = run_process(
            Launch {
                program: OsString::from("/bin/sh"),
                args: vec![OsString::from("-c"), OsString::from("sleep 10")],
                identity: None,
            },
            sample_req.clone(),
            Arc::clone(&bridge),
            &base_env,
            Duration::from_millis(60),
        )
        .await;
        assert!(slow_end.timed_out);

        // 5. ProcessJsStepEvaluator builders, decision(), sandbox_report(), and release_identity
        let eval = ProcessJsStepEvaluator::trusting_this_process(StepProcessCommand {
            program: PathBuf::from("/bin/sh"),
            args: vec![
                "-c".to_string(),
                r#"read _req; printf '{"kind":"result","success":true,"output":"eval-ok","errorMessage":null}\n'"#.to_string(),
            ],
            sandbox: StepSandboxPrograms {
                launcher: None,
                no_network: None,
                identities: 65000..=65001,
            },
        })
        .with_deadline_grace(Duration::from_millis(500));
        let report = eval.sandbox_report().await;
        assert!(report.is_some());
        let _ = eval
            .evaluate("return 1;", &json!({}), true, Duration::from_secs(2))
            .await;
        let _ = eval
            .evaluate_from_environment("return 1;", &json!({}), Duration::from_secs(2), &base_env)
            .await;

        // 6. IdentityLease drop + release_identity (missing launcher, failing launcher, ok launcher)
        let sandbox = Arc::new(StepSandbox {
            decision: OnceCell::new(),
            identities: SandboxIdentityPool::new(65432..=65436),
        });
        let id1 = sandbox.identities.acquire()?;
        release_identity(id1, Arc::clone(&sandbox), Some(PathBuf::from("/bin/true"))).await;
        let id2 = sandbox.identities.acquire()?;
        release_identity(id2, Arc::clone(&sandbox), Some(PathBuf::from("/bin/false"))).await;
        let id3 = sandbox.identities.acquire()?;
        release_identity(
            id3,
            Arc::clone(&sandbox),
            Some(PathBuf::from("/nonexistent-launcher-xyz")),
        )
        .await;
        let id4 = sandbox.identities.acquire()?;
        let lease = IdentityLease {
            identity: id4,
            sandbox: Arc::clone(&sandbox),
            launcher: Some(PathBuf::from("/bin/true")),
            released: false,
        };
        drop(lease);
        tokio::time::sleep(Duration::from_millis(25)).await;

        // 7. ProcessJsStepEvaluator with mock executable launcher (check/run/reap) + call_check/decide
        let tmp = TempDir::new()?;
        let launcher_path = tmp.path().join("mock-launcher.sh");
        std::fs::write(
            &launcher_path,
            "#!/bin/sh\nif [ \"$1\" = \"check\" ] || [ \"$1\" = \"reap\" ]; then exit 0; fi\nread _req\necho 'launcher-log' >&2\nprintf '{\"kind\":\"result\",\"success\":true,\"output\":\"launched-ok\",\"errorMessage\":null}\\n'\n",
        )?;
        std::fs::set_permissions(&launcher_path, std::fs::Permissions::from_mode(0o755))?;
        let non_exec = tmp.path().join("not-exec.sh");
        std::fs::write(&non_exec, "#!/bin/sh\nexit 0\n")?;
        std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644))?;
        let fail_check = tmp.path().join("fail-check.sh");
        std::fs::write(&fail_check, "#!/bin/sh\nexit 9\n")?;
        std::fs::set_permissions(&fail_check, std::fs::Permissions::from_mode(0o755))?;

        assert_eq!(call_check(&launcher_path).await, CheckAnswer::Exited(0));
        assert_eq!(call_check(&non_exec).await, CheckAnswer::NotRunnable);
        assert_eq!(call_check(&fail_check).await, CheckAnswer::Exited(9));
        assert_eq!(
            call_check(&tmp.path().join("missing-bin")).await,
            CheckAnswer::NotFound
        );
        let dec = decide(&StepSandboxPrograms {
            launcher: Some(launcher_path.clone()),
            no_network: Some(fail_check.clone()),
            identities: 65100..=65101,
        })
        .await;
        assert!(dec.own_user());

        let eval_launched = ProcessJsStepEvaluator::trusting_this_process(StepProcessCommand {
            program: PathBuf::from("/bin/true"),
            args: Vec::new(),
            sandbox: StepSandboxPrograms {
                launcher: Some(launcher_path.clone()),
                no_network: None,
                identities: 65100..=65100,
            },
        });
        let launched_res = eval_launched
            .evaluate("return 1;", &json!({}), false, Duration::from_secs(3))
            .await;
        assert!(launched_res.success);
        assert_eq!(launched_res.output, "launched-ok");

        // 8. run_step_process_io error paths: missing newline, invalid JSON, HTTP bridge error answer
        let (in_r1, mut in_w1) = tokio::io::duplex(128);
        let (out_r1, out_w1) = tokio::io::duplex(128);
        drop(in_w1.shutdown().await);
        assert_eq!(run_step_process_io(in_r1, out_w1).await, 2);
        drop(out_r1);

        let (in_r2, mut in_w2) = tokio::io::duplex(128);
        let (out_r2, out_w2) = tokio::io::duplex(128);
        in_w2.write_all(b"not-valid-json\n").await?;
        drop(in_w2);
        assert_eq!(run_step_process_io(in_r2, out_w2).await, 2);
        drop(out_r2);

        // HTTP bridge error answer path in run_step_process_io
        let (in_r3, mut in_w3) = tokio::io::duplex(64 * 1024);
        let (out_r3, out_w3) = tokio::io::duplex(64 * 1024);
        let err_req = StepRequest {
            script: r#"try { await axios.get("https://example.com"); return "unexpected"; } catch (e) { return "caught:" + e.message; }"#.to_string(),
            args: json!({}),
            timeout_ms: 5_000,
            memory_limit_bytes: 16 * 1024 * 1024,
            private_network_hint: String::new(),
        };
        let mut err_req_bytes = serde_json::to_vec(&err_req)?;
        err_req_bytes.push(b'\n');
        in_w3.write_all(&err_req_bytes).await?;
        let worker3 = tokio::spawn(run_step_process_io(in_r3, out_w3));
        let mut reader3 = BufReader::new(out_r3);
        let mut line3 = String::new();
        reader3.read_line(&mut line3).await?;
        let msg3: StepMessage = serde_json::from_str(&line3)?;
        if let StepMessage::Http { id, .. } = msg3 {
            let mut ans = serde_json::to_vec(&HttpAnswer {
                id,
                response: None,
                error: Some("egress blocked".to_string()),
            })?;
            ans.push(b'\n');
            in_w3.write_all(&ans).await?;
        }
        let mut res_line3 = String::new();
        reader3.read_line(&mut res_line3).await?;
        let final3: StepMessage = serde_json::from_str(&res_line3)?;
        assert!(matches!(final3, StepMessage::Result { success: true, .. }));
        assert_eq!(worker3.await?, 0);

        Ok(())
    }
}
