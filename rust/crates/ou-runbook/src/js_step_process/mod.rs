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
//!   [`MAX_SANDBOX_HTTP_CALL_LINE_BYTES`] each beside its body and
//!   [`MAX_SANDBOX_HTTP_CHANNEL_BYTES`] in all, and at most [`SANDBOX_LOG_BYTES`] of anything
//!   else it prints, which only the Runner's log sees;
//! - bounded HTTP: the Runner makes no more of the process's calls at once than a script may
//!   have in flight, sends and brings back no more for them than one may, keeps no more answers
//!   for it than it reads, and stops every call with the step ([`http_calls`]).
//!
//! A project's own Runner runs its JavaScript steps in its own process, as Node's did: they are
//! its project's own, as its Bash steps are.
//!
//! The channel is lines of JSON, a call's or an answer's body following its line ([`channel`]).
//! The Runner writes the step's request on the process's standard input, then one answer for each
//! HTTP call; the process writes each call, and last its result, on its standard output; its
//! standard error is its log.

mod channel;
mod http_calls;

pub use self::channel::{HttpAnswer, StepMessage};

use self::channel::{
    json_line, read_bounded, ChannelEnd, ChannelReader, FromStep, StepInput, StepOutput,
};
use self::http_calls::{cut_message, CallEnd, CallStart, HttpCalls, StepDnsLookup};
use crate::governance::RunnerJobResult;
use crate::js_step_sandbox::{
    decide, inherited_descriptors, inherited_descriptors_detail, SandboxDecision,
    SandboxIdentityPool, StepSandboxPrograms,
};
use crate::runner_runtime::{truncate_bytes, MAX_BASH_OUTPUT_BYTES, TRUNCATED_OUTPUT_MARKER};
use async_trait::async_trait;
use ou_http_kit::{SsrfPolicy, TrustRoots};
use ou_js_step_sandbox::exit;
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, PinnedHttpBridge, SandboxError,
    SandboxOptions, SandboxRunner,
};
use parking_lot::Mutex;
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
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{mpsc, oneshot, OnceCell};
use tokio::task::JoinSet;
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

/// One HTTP call's line, its body apart: the URL and the config a run lets a call have, the URL
/// percent-encoded, the config's text escaped and its bytes written as numbers.
pub const MAX_SANDBOX_HTTP_CALL_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Every HTTP call of one step together, bodies included (`MAX_SANDBOX_HTTP_CHANNEL_BYTES`): a
/// process that sends more is not the step's, and is stopped.
pub const MAX_SANDBOX_HTTP_CHANNEL_BYTES: usize = 64 * 1024 * 1024;

/// The output a result may hold: what a step may print, cut by its process already, with the line
/// that says so and a character the cut went through, which may be two bytes longer for it.
const MAX_REPORTED_OUTPUT_BYTES: usize = MAX_BASH_OUTPUT_BYTES + TRUNCATED_OUTPUT_MARKER.len() + 2;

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
    #[cfg(any(test, feature = "testkit"))]
    pub fn trusting_this_process(command: StepProcessCommand) -> Self {
        Self::new(command, TrustRoots::of_process())
    }

    /// The same, a step's process living `grace` past its time limit.
    #[cfg(any(test, feature = "testkit"))]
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
            PinnedHttpBridge::with_dns(policy, Arc::new(StepDnsLookup::new()))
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
    let group = ProcessGroup(
        child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .and_then(rustix::process::Pid::from_raw)
            .filter(|_| own_group),
    );
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        group.kill();
        let _ = child.kill().await;
        return ProcessEnd::default();
    };

    // What this step's process has the Runner do is held by this future alone, so that none of it
    // outlives the step, not even one whose future is dropped.
    let mut log = JoinSet::new();
    log.spawn(read_bounded(stderr, SANDBOX_LOG_BYTES));
    let mut calls = HttpCalls::new(bridge, Instant::now() + deadline);
    let served = serve_step(&request, stdin, stdout, &mut calls);
    let mut end = ProcessEnd::default();
    match tokio::time::timeout(deadline, served).await {
        Ok(read) => {
            end.result = read.result;
            end.reply_too_large = read.reply_too_large;
            end.channel_misused = read.misused;
        }
        Err(_) => end.timed_out = true,
    }
    calls.stop().await;
    if end.result.is_none() || end.timed_out || end.reply_too_large || end.channel_misused {
        group.kill();
        let _ = child.start_kill();
    }
    end.exit = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .ok()
        .and_then(Result::ok);
    if end.exit.is_none() {
        group.kill();
        let _ = child.kill().await;
    }
    // Whatever the group still holds goes with it.
    drop(group);
    end.log = tokio::time::timeout(Duration::from_secs(1), log.join_next())
        .await
        .ok()
        .flatten()
        .and_then(Result::ok)
        .unwrap_or_default();
    end
}

/// The process group of a step that runs as the Runner's user: killed whole, also when the step's
/// future is dropped before the step ends. None for a step the launcher holds.
struct ProcessGroup(Option<rustix::process::Pid>);

impl ProcessGroup {
    fn kill(&self) {
        if let Some(group) = self.0 {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        self.kill();
    }
}

/// What the Runner read of the step's channel.
#[derive(Debug, Default)]
struct ChannelRead {
    result: Option<RunnerJobResult>,
    reply_too_large: bool,
    misused: bool,
}

/// Hands the step's process its request, then makes its HTTP calls and answers them until its
/// result comes, its output ends, or it sends anything else than a step's process sends.
async fn serve_step(
    request: &StepRequest,
    stdin: impl AsyncWrite + Unpin,
    stdout: impl AsyncRead + Unpin,
    calls: &mut HttpCalls,
) -> ChannelRead {
    let misused = || ChannelRead {
        misused: true,
        ..ChannelRead::default()
    };
    let mut input = StepInput::new(stdin);
    input.push([json_line(request)]);
    let mut output = StepOutput::new(stdout);
    loop {
        // A process that does not read its answers gets no further call or answer until it does.
        let has_room = input.has_room();
        let message = tokio::select! {
            () = input.write_some(), if !input.is_empty() => continue,
            Some(end) = calls.next_end(), if has_room => {
                if let CallEnd::ToAnswer(id, outcome) = end {
                    input.push(HttpAnswer::written(id, outcome));
                }
                continue;
            }
            message = output.next(), if has_room && calls.has_room() => message,
            else => return ChannelRead::default(),
        };
        match message {
            Ok(FromStep::Call(id, call)) => match calls.start(id, *call) {
                CallStart::Made => {}
                CallStart::Refused(why) => {
                    input.push(HttpAnswer::written(id, Err(cut_message(&why))));
                }
                CallStart::NumberInUse => return misused(),
            },
            Ok(FromStep::GiveUp(id)) => calls.give_up(id),
            Ok(FromStep::Result {
                success,
                output,
                error_message,
            }) => {
                return ChannelRead {
                    result: Some(reported_result(success, &output, error_message.as_deref())),
                    ..ChannelRead::default()
                };
            }
            Ok(FromStep::ResultTooLarge) => {
                return ChannelRead {
                    reply_too_large: true,
                    ..ChannelRead::default()
                };
            }
            Err(ChannelEnd::Closed) => return ChannelRead::default(),
            Err(ChannelEnd::Broken) => return misused(),
        }
    }
}

/// The step's result as the Runner reports it: never more than a step may report, whatever its
/// process sent (`parseSandboxReply`).
fn reported_result(success: bool, output: &str, error_message: Option<&str>) -> RunnerJobResult {
    RunnerJobResult {
        success,
        output: truncate_bytes(output, MAX_REPORTED_OUTPUT_BYTES),
        structured_output: None,
        exit_code: None,
        error_message: error_message.map(cut_message),
    }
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

#[cfg(any(test, feature = "testkit"))]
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

/// What a call of the step's gets.
type CallOutcome = Result<HttpBridgeResponse, SandboxError>;

/// The calls the step waits on, by their numbers; none once the Runner answers no more.
type WaitingCalls = Mutex<Option<HashMap<u64, oneshot::Sender<CallOutcome>>>>;

/// What the step's process writes to the Runner, in the order it is written.
#[derive(Debug)]
enum ToRunner {
    /// A call and its body, or that the step gave one up.
    Http([Vec<u8>; 2]),
    /// The step's result, after which nothing is written.
    Result(Vec<u8>),
}

/// The step's HTTP, made by the Runner (`SandboxHttp`'s other end): each call written on the
/// channel, and its answer read back.
#[derive(Debug)]
struct ChannelHttpBridge {
    next_id: AtomicU64,
    to_runner: mpsc::UnboundedSender<ToRunner>,
    waiting: Arc<WaitingCalls>,
}

/// The Runner answers no call any more (`RUNNER_CLOSED_HTTP_CHANNEL_MESSAGE`).
fn runner_closed_the_channel() -> SandboxError {
    SandboxError::HttpError("The Runner closed the step's HTTP channel.".to_string())
}

#[async_trait]
impl HttpBridge for ChannelHttpBridge {
    /// The Runner makes the step's requests: the step's process opens no socket.
    fn opens_sockets(&self) -> bool {
        false
    }

    async fn execute(
        &self,
        mut request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (answered, answer) = oneshot::channel();
        self.waiting
            .lock()
            .as_mut()
            .ok_or_else(runner_closed_the_channel)?
            .insert(id, answered);
        let _waiting = WaitingCall { id, bridge: self };
        let body = request.body.take();
        let line = json_line(&StepMessage::Http {
            id,
            request: Box::new(request),
            body_bytes: body.as_ref().map(Vec::len),
        });
        self.to_runner
            .send(ToRunner::Http([line, body.unwrap_or_default()]))
            .map_err(|_| runner_closed_the_channel())?;
        answer.await.map_err(|_| runner_closed_the_channel())?
    }
}

/// A call the script waits on. Dropped before its answer, as when the script's own timeout for it
/// is up, it tells the Runner, which stops it: otherwise the calls a script gave up would go on
/// there, and take the places of the ones it makes next.
struct WaitingCall<'a> {
    id: u64,
    bridge: &'a ChannelHttpBridge,
}

impl Drop for WaitingCall<'_> {
    fn drop(&mut self) {
        let unanswered = self
            .bridge
            .waiting
            .lock()
            .as_mut()
            .and_then(|calls| calls.remove(&self.id));
        if unanswered.is_some() {
            let line = json_line(&StepMessage::GiveUp { id: self.id });
            let _ = self
                .bridge
                .to_runner
                .send(ToRunner::Http([line, Vec::new()]));
        }
    }
}

/// Writes what the step's process has for the Runner, each message whole, until its result.
async fn write_to_runner(
    mut out: impl AsyncWrite + Unpin,
    mut messages: mpsc::UnboundedReceiver<ToRunner>,
) -> std::io::Result<()> {
    while let Some(message) = messages.recv().await {
        match message {
            ToRunner::Http(pieces) => {
                for piece in pieces {
                    out.write_all(&piece).await?;
                }
                out.flush().await?;
            }
            ToRunner::Result(line) => {
                out.write_all(&line).await?;
                return out.flush().await;
            }
        }
    }
    Ok(())
}

/// Hands each of the Runner's answers to the call it names, until there are no more: then every
/// call still waiting fails, and every later one.
async fn read_answers(
    mut input: ChannelReader<impl AsyncRead + Unpin>,
    waiting: Arc<WaitingCalls>,
) {
    while let Some((id, outcome)) = next_answer(&mut input).await {
        let call = waiting.lock().as_mut().and_then(|calls| calls.remove(&id));
        if let Some(call) = call {
            let _ = call.send(outcome);
        }
    }
    *waiting.lock() = None;
}

async fn next_answer(
    input: &mut ChannelReader<impl AsyncRead + Unpin>,
) -> Option<(u64, CallOutcome)> {
    let line = input.line(MAX_SANDBOX_REQUEST_BYTES).await.ok()?;
    let answer: HttpAnswer = serde_json::from_slice(&line).ok()?;
    let body = input.bytes(answer.body_bytes).await.ok()?;
    let outcome = match answer.response {
        Some(response) => Ok(HttpBridgeResponse { body, ..response }),
        None => Err(SandboxError::HttpError(
            answer
                .error
                .unwrap_or_else(|| "HTTP request failed".to_string()),
        )),
    };
    Some((answer.id, outcome))
}

/// The step's process (`SandboxWorker`): reads its request, runs the script with its HTTP made
/// by the Runner, and writes its result. Returns the process's exit code.
pub async fn run_step_process() -> i32 {
    run_step_process_io(tokio::io::stdin(), tokio::io::stdout()).await
}

async fn run_step_process_io<R, W>(raw_input: R, raw_output: W) -> i32
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let mut input = ChannelReader::new(raw_input);
    let Ok(first) = input.line(MAX_SANDBOX_REQUEST_BYTES).await else {
        return 2;
    };
    let Ok(request) = serde_json::from_slice::<StepRequest>(&first) else {
        return 2;
    };

    let waiting = Arc::new(WaitingCalls::new(Some(HashMap::new())));
    let (to_runner, messages) = mpsc::unbounded_channel();
    let reader = tokio::spawn(read_answers(input, Arc::clone(&waiting)));
    let writer = tokio::spawn(write_to_runner(raw_output, messages));
    let options = SandboxOptions {
        args: request.args.into(),
        script_timeout_ms: request.timeout_ms,
        fuel_limit: u64::MAX,
        memory_limit_bytes: request.memory_limit_bytes,
        http_policy: SsrfPolicy {
            opaque_errors: true,
            ..SsrfPolicy::default()
        },
        http_bridge: Some(Arc::new(ChannelHttpBridge {
            next_id: AtomicU64::new(0),
            to_runner: to_runner.clone(),
            waiting,
        })),
        private_network_hint: request.private_network_hint,
        ..SandboxOptions::default()
    };
    let result = SandboxRunner::new()
        .run_code(&request.script, options)
        .await;
    let outcome = crate::runner_runtime::javascript_step_outcome(result);
    reader.abort();
    let result = json_line(&StepMessage::Result {
        success: outcome.success,
        output: outcome.output,
        error_message: outcome.error_message,
    });
    let _ = to_runner.send(ToRunner::Result(result));
    match writer.await {
        Ok(Ok(())) => 0,
        _ => 2,
    }
}

#[cfg(test)]
mod tests;
