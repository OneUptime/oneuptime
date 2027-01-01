//! Runner step execution (`Bash`, `JavaScript`, `Kubectl`, `Kubernetes`, `SSH`, `McpProxy`) and subprocess capture.

use super::*;
use crate::code_agent::without_runner_own_environment;
use crate::governance::{
    build_runbook_input_env, evaluate_kubectl_argv, redact_runner_own_credentials,
    redact_secret_values, KubectlPosture, RunbookStepType, RunnerJobOrigin, RunnerJobResult,
};
use crate::kubectl_policy::{js_trim, KubectlCommandTier};
use crate::kubectl_step::{
    build_in_cluster_kubeconfig, build_kubeconfig, describe_api_server,
    format_in_cluster_server_url, format_request_timeout, has_long_flag, in_cluster_api_server,
    kubectl_environment, kubectl_request_timeout_ms, normalize_cluster_identifier,
    payload_cluster_identifier, SERVICE_ACCOUNT_DIR,
};
use crate::ssh_step::{
    read_pinned_ssh_host_keys, unchecked_host_key_note, SshSignIn, SshTransport, SystemSshTransport,
};
use crate::step_dirs::{step_dir, PrivateDir, KUBECONFIG_DIRS};
use async_trait::async_trait;
use ou_config::js_json::{self, JsValue};
use ou_http_kit::{AllowlistEntry, SsrfPolicy, TrustRoots};
use ou_sandbox::{SandboxOptions, SandboxResult, SandboxRunner};
use parking_lot::{Mutex, RwLock};
use rustix::process::{Pid, Signal};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncRead;
use tokio::process::Command;
use tokio::sync::OnceCell;

// ============================================================================
// Step Executors (Bash, JavaScript, Kubectl/Kubernetes, SSH, McpProxy)
// ============================================================================

/// Pluggable JavaScript step evaluator.
#[async_trait]
pub trait JsStepEvaluator: Send + Sync + std::fmt::Debug {
    /// Runs a JavaScript runbook step with `args` (`{ inputs, trigger }`),
    /// for at most `timeout`, and reports it as Node's Runner reports one.
    async fn evaluate(
        &self,
        script: &str,
        args: &Value,
        is_global_runner: bool,
        timeout: Duration,
    ) -> RunnerJobResult;

    /// How a global Runner keeps its steps apart, as its heartbeat says it under
    /// `hostInfo.javaScriptSandbox` (`JavaScriptSandbox.getHostInfo`), deciding it first if it
    /// has not yet: none for an evaluator that runs no step in a process of its own.
    async fn sandbox_report(&self) -> Option<Value> {
        None
    }
}

/// What a JavaScript step that asks for a private network address is told
/// it can do instead, after the refusal's own sentence (Node's
/// `OWN_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT`).
const OWN_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT: &str = " A JavaScript step reaches public addresses only. Use a Bash step to call an address on this Runner's network.";

/// The same, on a global Runner (`GLOBAL_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT`).
const GLOBAL_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT: &str = " Global Runners reach the internet only, and so do JavaScript steps on your own Runners. Use a Bash step on one of your own Runners to call an address on your network.";

/// The memory a JavaScript step may hold: Node's isolate's
/// (`new ivm.Isolate({ memoryLimit: 128 })`, in MiB).
const JAVASCRIPT_STEP_MEMORY_LIMIT_BYTES: usize = 128 * 1024 * 1024;

/// The JavaScript step as Node's Runner runs one (`runJavaScriptLocally`,
/// `getJavaScriptSandboxPolicy`, `getJavaScriptStepOutcome`): the script in
/// the `ou-sandbox` interpreter, bounded as Node bounds it by the step's
/// timeout and 128 MiB, with no limit on how many statements it runs; it
/// reaches public addresses only, a refusal of a private network address
/// saying what does reach one (a global Runner's errors say no more than
/// that a target could not be reached, never what DNS answered); its
/// `console.log` lines and, when it returned a value, null included,
/// "Return: " and the value (text as it is, anything else as indented JSON)
/// as the output, cut to `MAX_BASH_OUTPUT_BYTES`; what it threw as the
/// error, the output kept. Its HTTPS requests trust the certificates the
/// Runner does, as Node's isolate's axios did.
#[derive(Debug, Clone)]
pub struct DefaultJsStepEvaluator {
    pub(super) trust_roots: TrustRoots,
}

impl DefaultJsStepEvaluator {
    /// An evaluator whose scripts' HTTPS requests trust `trust_roots`.
    pub fn new(trust_roots: TrustRoots) -> Self {
        Self { trust_roots }
    }

    /// What a step's script runs with: its arguments, its timeout and
    /// memory, the refusal of private addresses (a global Runner's opaque),
    /// and the certificates its HTTPS requests trust.
    pub fn options(
        &self,
        args: &Value,
        is_global_runner: bool,
        timeout: Duration,
    ) -> SandboxOptions {
        let private_network_hint = if is_global_runner {
            GLOBAL_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT
        } else {
            OWN_RUNNER_JAVASCRIPT_PRIVATE_NETWORK_HINT
        };
        SandboxOptions {
            args: args.into(),
            script_timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            fuel_limit: u64::MAX,
            memory_limit_bytes: JAVASCRIPT_STEP_MEMORY_LIMIT_BYTES,
            http_policy: SsrfPolicy {
                opaque_errors: is_global_runner,
                ..SsrfPolicy::default()
            },
            private_network_hint: private_network_hint.to_string(),
            trust_roots: self.trust_roots.clone(),
            ..SandboxOptions::default()
        }
    }
}

#[async_trait]
impl JsStepEvaluator for DefaultJsStepEvaluator {
    async fn evaluate(
        &self,
        script: &str,
        args: &Value,
        is_global_runner: bool,
        timeout: Duration,
    ) -> RunnerJobResult {
        let options = self.options(args, is_global_runner, timeout);
        javascript_step_outcome(SandboxRunner::new().run_code(script, options).await)
    }
}

/// A JavaScript step's report from what its script did (`getJavaScriptStepOutcome`): its
/// `console.log` lines and, when it returned a value, null included, "Return: " and the value
/// (text as it is, anything else as indented JSON), cut to `MAX_BASH_OUTPUT_BYTES`; what it threw
/// as the error, the output kept.
pub fn javascript_step_outcome(result: SandboxResult) -> RunnerJobResult {
    let mut lines = result.log_messages;
    if result.has_return_value {
        // As much of it as the output can keep: the cut below takes off the rest.
        let most = MAX_BASH_OUTPUT_BYTES;
        lines.push(match &result.return_value {
            JsValue::String(text) => {
                format!("Return: {}", &text[..text.floor_char_boundary(most)])
            }
            other => format!("Return: {}", js_json::stringify_indented_head(other, most)),
        });
    }
    let output = truncate_bytes(&lines.join("\n"), MAX_BASH_OUTPUT_BYTES);
    RunnerJobResult {
        success: result.script_error.is_none(),
        output,
        structured_output: None,
        exit_code: None,
        error_message: result.script_error,
    }
}

/// The certificates this process trusts, which a step's HTTPS requests trust where nothing
/// else is said.
#[cfg(any(test, feature = "testkit"))]
pub fn process_trust_roots() -> TrustRoots {
    TrustRoots::of_process()
}

/// This process's environment, as Node's `process.env` reads it.
pub fn process_environment() -> BTreeMap<String, String> {
    lossy_environment(std::env::vars_os().collect())
}

/// A global Runner could not start the step's own process (`STEP_NO_PRIVILEGE_MESSAGE`'s kin):
/// the step is not run in the Runner's own process instead.
pub const GLOBAL_RUNNER_STEP_PROCESS_UNAVAILABLE_MESSAGE: &str = "This global Runner could not start the JavaScript step in a process of its own, so the step was not run.";

/// The JavaScript steps of a Runner of either kind (`RunbookExecutor`'s choice): a project's own
/// Runner runs them in its own process, its project's own as its Bash steps are; a global Runner
/// runs each in a process of its own ([`crate::js_step_process`]), and never in its own process.
#[derive(Debug, Clone)]
pub struct RunnerJsStepEvaluator {
    local: DefaultJsStepEvaluator,
    #[cfg(unix)]
    own_process: Option<crate::js_step_process::ProcessJsStepEvaluator>,
}

impl RunnerJsStepEvaluator {
    /// The evaluator of a Runner whose scripts' HTTPS requests trust `trust_roots`: a global
    /// Runner's steps each in a process of this binary's one-step mode.
    pub fn new(trust_roots: TrustRoots) -> Self {
        Self {
            #[cfg(unix)]
            own_process: crate::js_step_process::StepProcessCommand::of_this_binary()
                .ok()
                .map(|command| {
                    crate::js_step_process::ProcessJsStepEvaluator::new(
                        command,
                        trust_roots.clone(),
                    )
                }),
            local: DefaultJsStepEvaluator::new(trust_roots),
        }
    }

    /// The same, a global Runner's steps each in a process `command` starts.
    #[cfg(all(unix, any(test, feature = "testkit")))]
    pub fn with_step_process(
        trust_roots: TrustRoots,
        command: crate::js_step_process::StepProcessCommand,
    ) -> Self {
        Self {
            own_process: Some(crate::js_step_process::ProcessJsStepEvaluator::new(
                command,
                trust_roots.clone(),
            )),
            local: DefaultJsStepEvaluator::new(trust_roots),
        }
    }
}

#[async_trait]
impl JsStepEvaluator for RunnerJsStepEvaluator {
    async fn evaluate(
        &self,
        script: &str,
        args: &Value,
        is_global_runner: bool,
        timeout: Duration,
    ) -> RunnerJobResult {
        if !is_global_runner {
            return self
                .local
                .evaluate(script, args, is_global_runner, timeout)
                .await;
        }
        #[cfg(unix)]
        if let Some(own_process) = &self.own_process {
            return own_process
                .evaluate(script, args, is_global_runner, timeout)
                .await;
        }
        RunnerJobResult {
            success: false,
            output: String::new(),
            structured_output: None,
            exit_code: None,
            error_message: Some(GLOBAL_RUNNER_STEP_PROCESS_UNAVAILABLE_MESSAGE.to_string()),
        }
    }

    async fn sandbox_report(&self) -> Option<Value> {
        #[cfg(unix)]
        if let Some(own_process) = &self.own_process {
            return own_process.sandbox_report().await;
        }
        None
    }
}

/// An environment's variables as Node's `process.env` reads them: a name or
/// value that is not UTF-8 is decoded lossily (each bad byte becomes U+FFFD)
/// where `std::env::vars()` would panic and take the Runner down.
fn lossy_environment(vars: Vec<(OsString, OsString)>) -> BTreeMap<String, String> {
    vars.into_iter()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

/// A command's stdout or stderr, read the same way whichever it is.
struct Pipe(Box<dyn AsyncRead + Unpin + Send>);

impl From<tokio::process::ChildStdout> for Pipe {
    fn from(pipe: tokio::process::ChildStdout) -> Self {
        Self(Box::new(pipe))
    }
}

impl From<tokio::process::ChildStderr> for Pipe {
    fn from(pipe: tokio::process::ChildStderr) -> Self {
        Self(Box::new(pipe))
    }
}

/// How much of a stream a command's run keeps.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Keep {
    /// Its first this many bytes.
    Head(usize),
    /// Its last this many bytes.
    Tail(usize),
}

/// What a command printed on one stream, as kept.
#[derive(Debug, Default)]
pub(crate) struct Captured {
    /// The bytes kept, decoded as UTF-8 once the stream ended (a bad or cut
    /// sequence as U+FFFD; Node decodes each chunk as it arrives, which can
    /// split a character between two chunks into two).
    pub(crate) text: String,
    /// More was printed than was kept.
    pub(crate) truncated: bool,
}

/// How long the Runner waits for stdout/stderr pipes to close after a command exits or is killed
/// before returning the output captured so far and dropping the readers (#21713).
const STDIO_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// How long the Runner waits to reap a killed direct child process after `kill_process_group`.
const CHILD_REAP_GRACE: Duration = Duration::from_secs(2);

/// Note appended when a background process left behind by a step kept stdout/stderr open past
/// [`STDIO_DRAIN_GRACE`] (#21713).
const DETACHED_PROCESS_STDIO_NOTE: &str = "[OneUptime] A background process left behind by this step kept stdout/stderr open after the step ended; the Runner stopped waiting for it.";

/// How a command the Runner ran for a step ended, as Node's host driver
/// reports it (`executeSpawnedCommand`, Runner/Sandbox/RunnerSandboxDriver.ts).
#[derive(Debug)]
pub(crate) enum CommandRun {
    /// It could not be started (Node's `spawnError`).
    NotStarted(std::io::Error),
    /// It ended, by itself or killed.
    Ended {
        /// What it printed on stdout.
        stdout: Captured,
        /// What it printed on stderr.
        stderr: Captured,
        /// Its exit code; `None` when a signal ended it.
        exit_code: Option<i32>,
        /// Its own timeout ran out and the Runner killed its process group.
        timed_out: bool,
        /// The Unix signal that ended the process, if it died from a signal.
        signal: Option<i32>,
        /// A background process left behind kept stdout or stderr open past the drain grace window.
        stdio_left_open: bool,
    },
}

/// Incremental bounded stream capture shared between a reader task and `run_command` so bytes
/// printed before a detached daemon wedges the pipe are never lost when the drain grace elapses.
struct StreamCapture {
    keep: Keep,
    kept: Vec<u8>,
    total: usize,
}

impl StreamCapture {
    fn new(keep: Keep) -> Self {
        Self {
            keep,
            kept: Vec::new(),
            total: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len());
        match self.keep {
            Keep::Head(max) => {
                let room = max.saturating_sub(self.kept.len());
                self.kept.extend_from_slice(&bytes[..bytes.len().min(room)]);
            }
            Keep::Tail(max) => {
                self.kept.extend_from_slice(bytes);
                if self.kept.len() > 2 * max {
                    self.kept.drain(..self.kept.len() - max);
                }
            }
        }
    }

    fn snapshot(&self) -> Captured {
        let kept = match self.keep {
            Keep::Tail(max) if self.kept.len() > max => &self.kept[self.kept.len() - max..],
            _ => &self.kept[..],
        };
        Captured {
            text: String::from_utf8_lossy(kept).into_owned(),
            truncated: self.total > kept.len(),
        }
    }
}

/// Runs `command` as Node's host driver does: no stdin, in a process group
/// of its own, killed with that whole group at `timeout_ms` (no timeout
/// for 0), and once the command ends whatever it left running in the group
/// is killed too (`reapProcessGroupOnClose`). Stdout and stderr are drained
/// for at most [`STDIO_DRAIN_GRACE`] so a detached daemon that inherited the
/// pipes cannot wedge the Runner indefinitely (#21713).
pub(crate) async fn run_command(
    mut command: Command,
    timeout_ms: u64,
    stdout: Keep,
    stderr: Keep,
) -> CommandRun {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => return CommandRun::NotStarted(err),
    };
    let group = child.id();
    let stdout_buf = Arc::new(Mutex::new(StreamCapture::new(stdout)));
    let stderr_buf = Arc::new(Mutex::new(StreamCapture::new(stderr)));
    let mut stdout_task = tokio::spawn(read_stream(
        child.stdout.take().map(Pipe::from),
        Arc::clone(&stdout_buf),
    ));
    let mut stderr_task = tokio::spawn(read_stream(
        child.stderr.take().map(Pipe::from),
        Arc::clone(&stderr_buf),
    ));

    let (status, timed_out) = if timeout_ms == 0 {
        (child.wait().await.ok(), false)
    } else {
        let timer = tokio::time::sleep(Duration::from_millis(timeout_ms));
        tokio::pin!(timer);
        tokio::select! {
            res = child.wait() => (res.ok(), false),
            () = &mut timer => {
                kill_process_group(group);
                let status = tokio::time::timeout(CHILD_REAP_GRACE, child.wait())
                    .await
                    .ok()
                    .and_then(Result::ok);
                (status, true)
            }
        }
    };
    // Reap any child processes still in the step's own process group so normal
    // background commands close their pipes right away.
    kill_process_group(group);

    let drain = async {
        let _ = tokio::join!(&mut stdout_task, &mut stderr_task);
    };
    let stdio_left_open = tokio::time::timeout(STDIO_DRAIN_GRACE, drain)
        .await
        .is_err();
    if stdio_left_open {
        stdout_task.abort();
        stderr_task.abort();
    }

    let stdout = stdout_buf.lock().snapshot();
    let stderr = stderr_buf.lock().snapshot();
    CommandRun::Ended {
        stdout,
        stderr,
        exit_code: status.and_then(|status| status.code()),
        timed_out,
        signal: status.and_then(|status| status.signal()),
        stdio_left_open,
    }
}

/// Human-readable reason when a step process was ended by a Unix signal rather than its own
/// timeout (#21713).
pub(crate) fn describe_signal_termination(signal: i32) -> String {
    if signal == 9 {
        return "Ended by signal 9 (SIGKILL): the system may have run out of memory".to_string();
    }
    let name = match signal {
        1 => Some("SIGHUP"),
        2 => Some("SIGINT"),
        3 => Some("SIGQUIT"),
        4 => Some("SIGILL"),
        6 => Some("SIGABRT"),
        7 => Some("SIGBUS"),
        8 => Some("SIGFPE"),
        11 => Some("SIGSEGV"),
        13 => Some("SIGPIPE"),
        14 => Some("SIGALRM"),
        15 => Some("SIGTERM"),
        _ => None,
    };
    match name {
        Some(name) => format!("Ended by signal {signal} ({name})"),
        None => format!("Ended by signal {signal}"),
    }
}

/// Node's message for a command that could not start: `spawn <program>
/// <errno>`, with the errno names of the two ways a missing or unusable
/// program fails; any other failure is described in the system's words.
fn spawn_error(program: &str, err: &std::io::Error) -> String {
    let reason = match err.kind() {
        std::io::ErrorKind::NotFound => "ENOENT".to_string(),
        std::io::ErrorKind::PermissionDenied => "EACCES".to_string(),
        _ => err.to_string(),
    };
    format!("spawn {program} {reason}")
}

/// Reads `pipe` to its end, appending every chunk into `capture`.
async fn read_stream(mut pipe: Option<Pipe>, capture: Arc<Mutex<StreamCapture>>) {
    let mut chunk = [0u8; 8_192];
    while let Some(read) = read_chunk(&mut pipe, &mut chunk).await {
        capture.lock().push(&chunk[..read]);
    }
}

/// The next bytes `pipe` gives, into `chunk`: `None` once it has ended or
/// failed. (A command's pipes are always there: `run_command` asks for both.)
async fn read_chunk(pipe: &mut Option<Pipe>, chunk: &mut [u8]) -> Option<usize> {
    let read = pipe.as_mut()?.0.read(chunk).await.ok()?;
    (read > 0).then_some(read)
}

/// How a step's exit code reads in its result: the number, or `?` when a
/// signal ended it (Node's `code ?? "?"`).
fn exit_code_text(exit_code: Option<i32>) -> String {
    match exit_code {
        Some(code) => code.to_string(),
        None => "?".to_string(),
    }
}

/// A kubectl step's output, as Node's `formatKubectlOutput`
/// (KubectlExecutor.ts): `[stdout]` then `[stderr]`. stderr (its end, where
/// kubectl's error is) is never cut to make room; stdout gets what is left
/// of `MAX_KUBECTL_OUTPUT_BYTES` and says so when it was cut. Node also
/// marks stdout the capture cut; the capture keeps more than stdout's room
/// here, so such stdout is always cut here too. stderr is cut at its front,
/// where the end of a secret that the cut went through would stay: a kubectl
/// step that carries secret variables, which none does
/// (`job_uses_runbook_variables`), would have to hide them before that cut.
fn format_kubectl_output(stdout: &str, stderr: &str, stderr_truncated: bool) -> String {
    let mut sections = Vec::new();
    let stderr_section = (!stderr.is_empty()).then(|| {
        let marker = if stderr_truncated {
            "... [earlier stderr truncated]\n"
        } else {
            ""
        };
        format!("[stderr]\n{marker}{stderr}")
    });
    if !stdout.is_empty() {
        let room = MAX_KUBECTL_OUTPUT_BYTES
            - stderr_section
                .as_ref()
                .map_or(0, |section| section.len() + 1)
            - "[stdout]\n".len();
        let section = match stdout.as_bytes().get(..room) {
            Some(head) if head.len() < stdout.len() => {
                let kept = String::from_utf8_lossy(head);
                let follows = if stderr_section.is_some() {
                    "; stderr follows"
                } else {
                    ""
                };
                format!(
                    "[stdout]\n{kept}\n... [output truncated: stdout cut at {} bytes{follows}]",
                    kept.len()
                )
            }
            _ => format!("[stdout]\n{stdout}"),
        };
        sections.push(section);
    }
    sections.extend(stderr_section);
    sections.join("\n")
}

/// kubectl's reason for a failure, as Node's `lastStderrLine`: the last
/// stderr line with anything on it, trimmed, cut at 500 characters.
fn last_stderr_line(stderr: &str) -> String {
    let last = stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or_default();
    if last.chars().count() > 500 {
        format!("{}...", last.chars().take(500).collect::<String>())
    } else {
        last.to_string()
    }
}

/// Why a kubectl step was killed, as Node's `describeKill`: with no output
/// at all, the API server it was trying to reach (the credential's, named
/// by `api_server`, or the in-cluster one) is most likely out of reach. Of
/// a change, which Node tells like a read, it is said that it may be there.
fn describe_kubectl_kill(
    timeout_in_ms: u64,
    is_change: bool,
    produced_output: bool,
    api_server: Option<&str>,
) -> String {
    let killed = format!("Killed (timeout {timeout_in_ms}ms)");
    if is_change {
        return format!("{killed}. The change may already have reached the cluster, which goes on with it when kubectl is gone: read with kubectl get what the command changes before running it again.");
    }
    if produced_output {
        return killed;
    }
    let target = match api_server {
        Some(api_server) => format!("the Kubernetes API server at {api_server}"),
        None => "the in-cluster Kubernetes API server".to_string(),
    };
    format!("{killed}: kubectl produced no output at all, so {target} is probably unreachable from this Runner. Check the API server address, the network path from the Runner (firewall, egress policy, proxy settings) and the CA certificate.")
}

/// A kubectl command's or a kubectl script's private directory, in the
/// Runner's kubeconfig directory in `temp_dir` (Node's
/// `createKubeconfigDir`): its kubeconfig (`config`, readable by the
/// Runner's user alone), an empty HOME and, beside it, the cache kubectl
/// makes; removed with everything in it when the step is done. Returns it
/// and where its kubeconfig is.
fn private_kubeconfig_dir(
    temp_dir: &Path,
    kubeconfig: &str,
) -> std::io::Result<(PrivateDir, PathBuf)> {
    let dir = step_dir(temp_dir, &KUBECONFIG_DIRS)?;
    let config = dir.write_file("config", kubeconfig, 0o600)?;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(dir.path().join("home"))?;
    Ok((dir, config))
}

/// SIGKILLs every process of the group `group` leads, as Node's
/// `process.kill(-pid, "SIGKILL")`, directly via safe `rustix` without
/// spawning a shell subprocess. A group that is already gone (`ESRCH`) is
/// ignored.
fn kill_process_group(group: Option<u32>) {
    if let Some(pgid) = group
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(pgid, Signal::KILL);
    }
}

/// The environment variables holding the Runner's own credentials, besides
/// the key it presents: the key it was started with and Node's
/// `RUNNER_OWN_ENVIRONMENT_NAMES` (Runner/Utils/RunnerCredentialRedaction.ts).
const RUNNER_OWN_CREDENTIAL_NAMES: &[&str] = &[
    "ONEUPTIME_RUNNER_KEY",
    "ONEUPTIME_INGESTION_KEY",
    "ONEUPTIME_SECRET",
];

/// Node's `redactJobResult` then `redactRunnerCredentialsFromResult`
/// (Runner/Services/RunbookExecutor.ts), on one text of a step's result.
fn hide_step_secrets(text: &str, secret_values: &[String], credentials: &[String]) -> String {
    redact_runner_own_credentials(&redact_secret_values(text, secret_values), credentials)
}

/// Step execution context passed to `RunnerStepExecutor`.
pub struct RunnerStepExecutor {
    /// Runner config (posture, allowlists, mode flags).
    pub config: RunnerConfig,
    /// Runner's own key for Runner-side redaction.
    pub runner_key: String,
    /// Dynamically registered Runner key (set after legacy kubernetes-agent registration).
    dynamic_runner_key: RwLock<Option<String>>,
    /// JavaScript step evaluator.
    pub js_evaluator: Arc<dyn JsStepEvaluator>,
    /// SSH transport.
    pub ssh_transport: Arc<dyn SshTransport>,
    /// Optional kubectl binary path override (defaults to `"kubectl"`).
    pub kubectl_binary: String,
    /// The version it says it has, once it was asked.
    pub(super) kubectl_version: OnceCell<Option<String>>,
    /// Where the pod's ServiceAccount is mounted (defaults to
    /// `SERVICE_ACCOUNT_DIR`), for the Kubernetes agent's in-cluster Runner.
    pub service_account_dir: PathBuf,
    /// The temporary directory a kubectl step's private directory is made
    /// in (defaults to the Runner's, `config.temp_dir`).
    pub work_dir: Option<PathBuf>,
    /// Optional base environment override for Bash steps (defaults to process env).
    pub base_env_override: Option<BTreeMap<String, String>>,
    /// Addresses an MCP call's requests reach whatever the egress check
    /// says of them: a test's own server. None in production, where the
    /// check is Node's (`allowPrivateNetwork` decides private networks).
    pub mcp_egress_allowlist: Vec<AllowlistEntry>,
    /// What OneUptime last told the Runner (its grants, whether it is
    /// global), shared with the loop that hears it.
    pub standing: Arc<RunnerStanding>,
    /// The certificates the Runner's own HTTPS clients trust (see
    /// [`RunnerConfig::trust_roots`]).
    pub trust_roots: TrustRoots,
}

/// The Runner's key, and the environment a Bash step is handed, are secrets:
/// neither is printed.
impl fmt::Debug for RunnerStepExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunnerStepExecutor")
            .field("config", &self.config)
            .field("kubectl_binary", &self.kubectl_binary)
            .field("service_account_dir", &self.service_account_dir)
            .field("work_dir", &self.work_dir)
            .field("mcp_egress_allowlist", &self.mcp_egress_allowlist)
            .field("standing", &self.standing)
            .finish_non_exhaustive()
    }
}

impl RunnerStepExecutor {
    /// Creates a production step executor from `config` and `runner_key`.
    pub fn new(config: RunnerConfig, runner_key: impl Into<String>) -> Self {
        let (trust_roots, warning) = config.trust_roots();
        if let Some(warning) = warning {
            tracing::warn!("{warning}");
        }
        Self {
            js_evaluator: Arc::new(RunnerJsStepEvaluator::new(trust_roots.clone())),
            trust_roots,
            standing: Arc::new(RunnerStanding::new(&config)),
            ssh_transport: Arc::new(SystemSshTransport {
                work_dir: Some(config.temp_dir.clone()),
                ..SystemSshTransport::default()
            }),
            config,
            runner_key: runner_key.into(),
            dynamic_runner_key: RwLock::new(None),
            kubectl_binary: "kubectl".to_string(),
            kubectl_version: OnceCell::new(),
            service_account_dir: PathBuf::from(SERVICE_ACCOUNT_DIR),
            work_dir: None,
            base_env_override: None,
            mcp_egress_allowlist: Vec::new(),
        }
    }

    /// Updates the Runner's active key for output redaction (used after legacy
    /// kubernetes-agent registration issues a rotated `runnerKey`).
    pub fn set_runner_key(&self, key: impl Into<String>) {
        *self.dynamic_runner_key.write() = Some(key.into());
    }

    /// Where a kubectl step's private directory is made.
    fn temp_dir(&self) -> PathBuf {
        self.work_dir
            .clone()
            .unwrap_or_else(|| self.config.temp_dir.clone())
    }

    /// Why this Runner refuses `job` without running it, in Node's words and
    /// order (`prepareStep`, RunbookExecutor.ts), whatever the server sent:
    /// the Kubernetes agent's in-cluster Runner runs kubectl only
    /// (`KubernetesAgentMode`); a Global Runner runs only a runbook's own
    /// JavaScript steps, never with a credential (`GlobalRunnerMode`); an AI
    /// command is checked again here (`ai_command_refusal`); no Runner runs a
    /// step type the server runs itself.
    pub(super) fn refusal(&self, job: &ClaimedRunnerJob) -> Option<String> {
        let step_type = job.step_type.name();
        if self.config.is_kubernetes_agent_mode && job.step_type != RunbookStepType::Kubectl {
            return Some(format!(
                "This Runner is the Kubernetes agent's in-cluster Runner: it only runs policy-tiered kubectl for OneUptime AI and never {step_type} steps. Bash and SSH commands need a Runner installed on a host (Runbooks > Runners)."
            ));
        }
        if self.standing.is_global_runner() {
            if !job.step_type.is_global_runner_allowed() {
                return Some(format!(
                    "This is a global Runner: it runs JavaScript steps for every project, in a sandbox, and never {step_type} steps. Pick one of your own Runners for this step (Runbooks > Runners)."
                ));
            }
            if job.origin != RunnerJobOrigin::Runbook {
                return Some("This is a global Runner: it runs a runbook's own steps only, never commands composed by OneUptime AI.".to_string());
            }
            if job
                .credential
                .as_ref()
                .is_some_and(|credential| !credential.is_null())
            {
                return Some("This is a global Runner: it is never handed a credential. Pick one of your own Runners for a step that needs one (Runbooks > Runners).".to_string());
            }
        }
        if job.origin.is_ai_origin() {
            if let Some(refusal) = self.ai_command_refusal(job, step_type) {
                return Some(refusal);
            }
        }
        if let Some(refusal) = missing_part_refusal(job, step_type) {
            return Some(refusal);
        }
        (!job.step_type.is_runner_side()).then(|| format!("Unsupported step type: {step_type}"))
    }

    /// Node's defence in depth for a command OneUptime AI composed
    /// (`prepareStep`): this host's own refusal of AI commands, an
    /// investigation that is anything but kubectl, a step type AI may not
    /// use, an SSH job that carries a script, and the command denylist, all
    /// checked here, where no server can skip them.
    fn ai_command_refusal(&self, job: &ClaimedRunnerJob, step_type: &str) -> Option<String> {
        if !self.standing.capabilities().can_run_ai_commands {
            return Some(
                "This Runner does not accept AI-composed commands (disabled locally or by the dashboard).".to_string(),
            );
        }
        if job.origin == RunnerJobOrigin::AiInvestigation
            && job.step_type != RunbookStepType::Kubectl
        {
            return Some(format!(
                "AI investigation jobs may only run read-only kubectl, not {step_type}."
            ));
        }
        let command = match job.step_type {
            RunbookStepType::Kubectl => return None,
            RunbookStepType::Bash => job.script.clone(),
            RunbookStepType::Ssh if ssh_script(&job.payload).is_some() => {
                return Some("AI-composed SSH jobs carry a command, never a script.".to_string());
            }
            RunbookStepType::Ssh => ssh_command_to_run(&job.payload),
            _ => {
                return Some(format!(
                    "AI-composed jobs may not use step type {step_type}."
                ));
            }
        };
        ou_resource_policy::shell::deny_reason(&command)
            .map(|reason| format!("Refused by the Runner's command policy: {reason}."))
    }

    /// Executes a claimed job and guarantees Runner-side secret redaction of output & error.
    pub fn execute<'a>(&'a self, job: &'a ClaimedRunnerJob) -> BoxedFuture<'a, RunnerJobResult> {
        Box::pin(self.execute_job(job))
    }

    async fn execute_job(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        if let Some(refusal) = self.refusal(job) {
            return RunnerJobResult {
                success: false,
                output: String::new(),
                structured_output: None,
                exit_code: None,
                error_message: Some(refusal),
            };
        }

        let mut raw = match job.step_type {
            RunbookStepType::Bash => self.execute_bash(job).await,
            RunbookStepType::JavaScript => self.execute_javascript(job).await,
            RunbookStepType::Ssh => self.execute_ssh(job).await,
            RunbookStepType::McpProxy => self.execute_mcp_proxy(job).await,
            RunbookStepType::Kubernetes => self.execute_kubernetes(job).await,
            // `refusal` leaves only runner-side step types; the rest run kubectl.
            _ => self.execute_kubectl(job).await,
        };

        // Runner-side pass of the double-redaction invariant, as Node's
        // RunbookExecutor does it: the secret runbook variables the job was
        // handed (redactJobResult), then the Runner's own credentials
        // (redactRunnerCredentialsFromResult): the key it presents and the
        // ones it was started with (RunnerCredentialRedaction).
        let credentials = self.own_credentials(&self.base_environment());
        raw.output = hide_step_secrets(&raw.output, &job.secret_values, &credentials);
        raw.error_message = raw
            .error_message
            .as_deref()
            .map(|message| hide_step_secrets(message, &job.secret_values, &credentials));
        raw
    }

    /// The environment a step's command starts from: the override, or the
    /// Runner's own process environment.
    pub(super) fn base_environment(&self) -> BTreeMap<String, String> {
        match &self.base_env_override {
            Some(env) => env.clone(),
            None => lossy_environment(std::env::vars_os().collect()),
        }
    }

    /// Node's `runBash` (Runner/Utils/RunBash.ts): the script runs with
    /// bash in its own process group, without the Runner's own settings;
    /// its stdout and stderr are kept apart, each to `MAX_BASH_OUTPUT_BYTES`,
    /// and reported as `[stdout]` then `[stderr]`; at its timeout (none for
    /// 0) the whole group is killed.
    async fn execute_bash(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        self.run_bash_script(job, &job.script, None).await
    }

    /// A Kubernetes step, as Node's `prepareStep` routes one: its kubectl
    /// script run as a Bash step is (`KubectlScriptExecutor`), with
    /// KUBECONFIG pointing at the kubeconfig the server sent, written to a
    /// private file of the step's own, or with this Runner's own access when
    /// it sent none; a credential that is no kubeconfig is refused rather
    /// than ignored. A step written as a Kubernetes API action, a restart or
    /// a scale, is the one PATCH Node's `KubernetesExecutor` sends, on the
    /// credential the server resolved for it.
    async fn execute_kubernetes(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        let failure = |message: String| RunnerJobResult {
            success: false,
            output: String::new(),
            structured_output: None,
            exit_code: None,
            error_message: Some(message),
        };
        let Some(script) = kubernetes_script(&job.payload) else {
            // `refusal` saw to it that an action came with its credential.
            let credential = job.credential.as_ref().unwrap_or(&Value::Null);
            return crate::kubernetes_action::execute(
                &job.payload,
                credential,
                job.timeout_in_ms,
                &self.base_environment(),
                &self.trust_roots,
                self.standing.is_global_runner(),
            )
            .await;
        };
        let credential = job
            .credential
            .as_ref()
            .filter(|credential| !credential.is_null());
        let kubeconfig = kubeconfig_from_credential(credential);
        if kubeconfig.trim().is_empty() {
            if credential.is_some() {
                return failure(
                    "This kubectl step was handed a credential that is not a kubeconfig, so it was not run."
                        .to_string(),
                );
            }
            return self.run_bash_script(job, script, None).await;
        }
        match private_kubeconfig_dir(&self.temp_dir(), kubeconfig) {
            Ok((_dir, path)) => self.run_bash_script(job, script, Some(&path)).await,
            Err(err) => failure(format!(
                "Could not prepare the kubeconfig for this step: {err}"
            )),
        }
    }

    /// `script` run with bash as Node's `runBash` runs a step's, in the
    /// step's environment (`getBashEnvironment`), and with KUBECONFIG set
    /// to `kubeconfig` when given.
    async fn run_bash_script(
        &self,
        job: &ClaimedRunnerJob,
        script: &str,
        kubeconfig: Option<&Path>,
    ) -> RunnerJobResult {
        let base_env = self.base_environment();
        let mut clean_env = without_runner_own_environment(&base_env);

        // Inject runbook inputs strictly as `ONEUPTIME_INPUT_*` / `ONEUPTIME_INPUTS` / `ONEUPTIME_TRIGGER`
        // — NEVER interpolated into script text. A job sent without inputs
        // (one outside a run, such as an AI command) gets none of them, as
        // Node's `getBashEnvironment`.
        if !job.inputs.is_null() {
            let empty_map = Map::new();
            let inputs_map = job.inputs.as_object().unwrap_or(&empty_map);
            clean_env.extend(build_runbook_input_env(inputs_map, job.trigger.as_deref()));
        }
        if let Some(kubeconfig) = kubeconfig {
            clean_env.insert(
                "KUBECONFIG".to_string(),
                kubeconfig.to_string_lossy().into_owned(),
            );
        }

        let mut command = Command::new("bash");
        command.arg("-c").arg(script).env_clear().envs(clean_env);

        let (stdout, stderr, exit_code, timed_out, signal, stdio_left_open) = match run_command(
            command,
            job.timeout_in_ms,
            Keep::Head(MAX_BASH_OUTPUT_BYTES),
            Keep::Head(MAX_BASH_OUTPUT_BYTES),
        )
        .await
        {
            CommandRun::NotStarted(err) => {
                return RunnerJobResult {
                    success: false,
                    output: String::new(),
                    structured_output: None,
                    exit_code: None,
                    error_message: Some(spawn_error("bash", &err)),
                };
            }
            CommandRun::Ended {
                stdout,
                stderr,
                exit_code,
                timed_out,
                signal,
                stdio_left_open,
            } => (
                stdout.text,
                stderr.text,
                exit_code,
                timed_out,
                signal,
                stdio_left_open,
            ),
        };
        let mut combined = [("[stdout]", stdout), ("[stderr]", stderr)]
            .iter()
            .filter(|(_, text)| !text.is_empty())
            .map(|(header, text)| format!("{header}\n{text}"))
            .collect::<Vec<_>>()
            .join("\n");
        if stdio_left_open {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(DETACHED_PROCESS_STDIO_NOTE);
        }
        let output = truncate_bytes(&combined, MAX_BASH_OUTPUT_BYTES);
        if timed_out {
            return RunnerJobResult {
                success: false,
                output,
                structured_output: None,
                exit_code: None,
                error_message: Some(format!("Killed (timeout {}ms)", job.timeout_in_ms)),
            };
        }
        if let Some(sig) = signal {
            return RunnerJobResult {
                success: false,
                output,
                structured_output: None,
                exit_code: None,
                error_message: Some(describe_signal_termination(sig)),
            };
        }
        let success = exit_code == Some(0);
        RunnerJobResult {
            success,
            output,
            structured_output: None,
            exit_code,
            error_message: (!success).then(|| format!("Exit code {}", exit_code_text(exit_code))),
        }
    }

    async fn execute_javascript(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        // Node's `getRunbookInputArgs`, for a job sent with inputs.
        let args = if job.inputs.is_null() {
            json!({})
        } else {
            json!({
                "inputs": if job.inputs.is_object() { job.inputs.clone() } else { json!({}) },
                "trigger": job.trigger,
            })
        };
        let timeout = Duration::from_millis(job.timeout_in_ms.max(1_000));
        self.js_evaluator
            .evaluate(
                &job.script,
                &args,
                self.standing.is_global_runner(),
                timeout,
            )
            .await
    }

    /// Node's kubectl run (`KubectlExecutor.execute` and `spawnKubectl`,
    /// Runner/Services/KubectlExecutor.ts): an argv of strings only, checked
    /// before kubectl starts and never handed to a shell; the cluster the
    /// job's credential names, or for the Kubernetes agent's in-cluster
    /// Runner of that very cluster its pod's ServiceAccount, written out as
    /// a kubeconfig of the step's own; nothing else of this host's (its
    /// kubeconfig, HOME, kuberc or environment); kubectl killed at the
    /// step's timeout (none for 0); its result in Node's words.
    async fn execute_kubectl(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        let failure = |message: String| RunnerJobResult {
            success: false,
            output: String::new(),
            structured_output: None,
            exit_code: None,
            error_message: Some(message),
        };
        // A word that is not a string refuses the whole command: dropped,
        // it would change what the command does.
        let args: Option<Vec<String>> = job
            .payload
            .get("args")
            .and_then(Value::as_array)
            .filter(|words| !words.is_empty())
            .and_then(|words| {
                words
                    .iter()
                    .map(|word| word.as_str().map(str::to_string))
                    .collect()
            });
        let Some(args) = args else {
            return failure("Kubectl job arrived without an argv to run.".to_string());
        };

        let base_env = self.base_environment();
        let credential = job
            .credential
            .as_ref()
            .filter(|credential| !credential.is_null());
        let field = |name: &str| js_text(credential.and_then(|credential| credential.get(name)));
        let (api_server_url, token) = (field("apiServerUrl"), field("token"));
        let uses_credential = !api_server_url.is_empty() && !token.is_empty();

        let posture = self.kubectl_posture();
        let is_change = match evaluate_kubectl_argv(&args, job.origin, &posture, uses_credential) {
            Ok(policy) => policy.tier != KubectlCommandTier::Read,
            Err(err) => return failure(err.to_string()),
        };
        let kubeconfig = if uses_credential {
            let ca = field("caCertificate");
            build_kubeconfig(&api_server_url, &token, Some(ca.as_str()))
        } else if credential.is_some() {
            return failure(
                "The Kubernetes credential is missing an API server URL or token.".to_string(),
            );
        } else {
            match self.own_service_account_kubeconfig(job, &base_env) {
                Ok(kubeconfig) => kubeconfig,
                Err(refusal) => return failure(refusal),
            }
        };
        let (dir, _) = match private_kubeconfig_dir(&self.temp_dir(), &kubeconfig) {
            Ok(written) => written,
            Err(err) => {
                return failure(format!(
                    "{}: {err}",
                    if uses_credential {
                        "Could not prepare the Kubernetes credential"
                    } else {
                        "Could not prepare the in-cluster kubeconfig for kubectl"
                    }
                ));
            }
        };

        // Every API call is bounded well inside the step's time, so kubectl
        // says what went wrong before it is killed.
        let mut final_args = vec![
            "--kubeconfig".to_string(),
            dir.path().join("config").display().to_string(),
        ];
        if !has_long_flag(&args, "request-timeout") {
            final_args.push(format!(
                "--request-timeout={}",
                format_request_timeout(kubectl_request_timeout_ms(job.timeout_in_ms))
            ));
        }
        final_args.extend(args);
        let mut command = Command::new(&self.kubectl_binary);
        command
            .args(&final_args)
            .env_clear()
            .envs(kubectl_environment(&base_env, dir.path(), uses_credential))
            .current_dir(dir.path().join("home"));

        let (stdout, stderr, exit_code, timed_out, signal) = match run_command(
            command,
            job.timeout_in_ms,
            Keep::Head(MAX_KUBECTL_OUTPUT_BYTES),
            Keep::Tail(KUBECTL_STDERR_MAX_BYTES),
        )
        .await
        {
            CommandRun::NotStarted(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return failure("kubectl is not installed on this Runner. Use the oneuptime/runner image (which bundles kubectl) or install kubectl on the host.".to_string());
            }
            CommandRun::NotStarted(err) => return failure(spawn_error("kubectl", &err)),
            CommandRun::Ended {
                stdout,
                stderr,
                exit_code,
                timed_out,
                signal,
                ..
            } => (stdout, stderr, exit_code, timed_out, signal),
        };
        let stdout_text = ou_wire::storable_text(&stdout.text);
        let stderr_text = ou_wire::storable_text(&stderr.text);
        let output = format_kubectl_output(&stdout_text, &stderr_text, stderr.truncated);
        // Hidden before the cut: nothing knows the beginning of a secret afterwards.
        let reason = last_stderr_line(&hide_step_secrets(
            &stderr_text,
            &job.secret_values,
            &self.own_credentials(&base_env),
        ));
        if timed_out {
            let produced_output = !stdout_text.trim().is_empty() || !stderr_text.trim().is_empty();
            let api_server = uses_credential.then(|| describe_api_server(&api_server_url));
            return RunnerJobResult {
                output,
                ..failure(describe_kubectl_kill(
                    job.timeout_in_ms,
                    is_change,
                    produced_output,
                    api_server.as_deref(),
                ))
            };
        }
        if let Some(sig) = signal {
            let message = describe_signal_termination(sig);
            return RunnerJobResult {
                output,
                exit_code: None,
                ..failure(if reason.is_empty() {
                    message
                } else {
                    format!("{message}: {reason}")
                })
            };
        }
        if exit_code == Some(0) {
            return RunnerJobResult {
                success: true,
                output,
                structured_output: None,
                exit_code,
                error_message: None,
            };
        }
        let message = format!("Exit code {}", exit_code_text(exit_code));
        RunnerJobResult {
            output,
            exit_code,
            ..failure(if reason.is_empty() {
                message
            } else {
                format!("{message}: {reason}")
            })
        }
    }

    /// The posture kubectl is judged by: the configured one, with the pod's
    /// own namespace read from its ServiceAccount when the Runner was not
    /// told it (Node's `KubernetesPosture.getOwnPodNamespace`).
    fn kubectl_posture(&self) -> KubectlPosture {
        let mut posture = self.config.kubectl_posture.clone();
        if posture.runner_pod_namespace.is_none() {
            posture.runner_pod_namespace =
                std::fs::read_to_string(self.service_account_dir.join("namespace"))
                    .ok()
                    .map(|namespace| js_trim(&namespace).to_string())
                    .filter(|namespace| !namespace.is_empty());
        }
        posture
    }

    /// The API server of the cluster this Runner's pod is in, when it is the Kubernetes agent's
    /// in-cluster Runner and has its pod's ServiceAccount (Node's `canUseOwnServiceAccount`).
    pub(super) fn own_api_server(
        &self,
        base_env: &BTreeMap<String, String>,
    ) -> Option<(String, String)> {
        in_cluster_api_server(base_env)
            .filter(|_| self.config.is_kubernetes_agent_mode)
            .filter(|_| self.service_account_dir.join("token").is_file())
    }

    /// The kubeconfig of a kubectl job that carries no credential: its
    /// pod's own ServiceAccount, which only the Kubernetes agent's
    /// in-cluster Runner of the very cluster the job names may use; or why
    /// not, in Node's words (`KubectlExecutor.execute`,
    /// `getInClusterAccessRefusal`). Any other Runner in a pod would run the
    /// command against whatever cluster that pod lives in.
    fn own_service_account_kubeconfig(
        &self,
        job: &ClaimedRunnerJob,
        base_env: &BTreeMap<String, String>,
    ) -> Result<String, String> {
        let Some((host, port)) = self.own_api_server(base_env) else {
            return Err("This kubectl command has no Kubernetes credential, and only the in-cluster Runner installed by the Kubernetes agent chart may run kubectl with its pod's own ServiceAccount — this Runner is not that Runner (or is not running inside a cluster). Install the Kubernetes AI agent in that cluster (it ships with the Kubernetes agent chart: helm upgrade ... --reset-then-reuse-values --set aiAgent.enabled=true), or reach the cluster through a Runner with a Kubernetes credential.".to_string());
        };
        let job_cluster = payload_cluster_identifier(&job.payload);
        let own_cluster = self
            .config
            .cluster_identifier
            .as_deref()
            .map(str::trim)
            .unwrap_or_default();
        let same_cluster = !job_cluster.is_empty()
            && !own_cluster.is_empty()
            && normalize_cluster_identifier(&job_cluster)
                == normalize_cluster_identifier(own_cluster);
        if !same_cluster {
            let named = |cluster: &str| {
                if cluster.is_empty() {
                    "(not specified)".to_string()
                } else {
                    cluster.to_string()
                }
            };
            return Err(format!(
                "Refused by the Runner: this kubectl command targets cluster \"{}\" but this Runner is the Kubernetes agent of cluster \"{}\" and only runs credential-less kubectl for its own cluster. Check that this Runner was installed in that cluster (its ONEUPTIME_KUBERNETES_CLUSTER_NAME must match the cluster's identifier), or upgrade the Kubernetes agent chart so the Kubernetes AI agent replaces it.",
                named(&job_cluster),
                named(&normalize_cluster_identifier(own_cluster)),
            ));
        }
        let ca = self.service_account_dir.join("ca.crt");
        if !ca.is_file() {
            return Err(format!(
                "Refused by the Runner: this kubectl command must run with the pod's own ServiceAccount, but {} is not mounted in this pod. Make sure the pod's ServiceAccount token is mounted (automountServiceAccountToken must not be false on the pod or its ServiceAccount).",
                ca.display()
            ));
        }
        Ok(build_in_cluster_kubeconfig(
            &format_in_cluster_server_url(&host, &port),
            &self.service_account_dir,
            self.kubectl_posture().runner_pod_namespace.as_deref(),
        ))
    }

    /// Node's `SSHExecutor.execute`: the machine, the user, the port, the
    /// key and the host keys all come from the step's credential, never from
    /// its instructions; a script runs with bash there, quoted once and whole.
    async fn execute_ssh(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        let failure = |message: &str| RunnerJobResult {
            success: false,
            output: String::new(),
            structured_output: None,
            exit_code: None,
            error_message: Some(message.to_string()),
        };
        // `refusal` lets no SSH job through without its credential.
        let credential = job.credential.as_ref().unwrap_or(&Value::Null);
        let text = |name: &str| js_text(credential.get(name));
        let (hostname, username) = (text("hostname"), text("username"));
        if hostname.is_empty() || username.is_empty() {
            return failure("SSH credential is missing a hostname or username.");
        }
        let command = ssh_command_to_run(&job.payload);
        if command.is_empty() {
            return failure("SSH step has no script to run.");
        }
        let secret = |name: &str| Some(text(name)).filter(|value| !value.is_empty());
        let (private_key, password) = (secret("privateKey"), secret("password"));
        if private_key.is_none() && password.is_none() {
            return failure("SSH credential has neither a private key nor a password.");
        }
        let Some(port) = ssh_port(credential.get("port")) else {
            return failure("The SSH credential's port is not a port number (1 to 65535).");
        };
        let sign_in = SshSignIn {
            hostname,
            port,
            username,
            command,
            private_key,
            passphrase: secret("passphrase"),
            password,
            pinned_host_keys: read_pinned_ssh_host_keys(credential.get("hostKeys")),
            timeout: Duration::from_millis(job.timeout_in_ms),
        };
        match self.ssh_transport.run_ssh(&sign_in).await {
            Ok(run) => {
                let mut output = truncate_bytes(&run.output, MAX_BASH_OUTPUT_BYTES);
                // A step that names no host key says which one it signed in to.
                if let Some(presented) = run
                    .presented_host_key
                    .filter(|_| sign_in.pinned_host_keys.is_empty())
                {
                    if !output.is_empty() {
                        output.push('\n');
                    }
                    output.push_str(&unchecked_host_key_note(&presented));
                }
                let success = run.exit_code == 0;
                RunnerJobResult {
                    success,
                    output,
                    structured_output: None,
                    exit_code: Some(run.exit_code),
                    error_message: (!success)
                        .then(|| format!("Command exited with code {}.", run.exit_code)),
                }
            }
            Err(failed) => RunnerJobResult {
                success: false,
                output: truncate_bytes(&failed.output, MAX_BASH_OUTPUT_BYTES),
                structured_output: None,
                exit_code: None,
                error_message: Some(failed.message),
            },
        }
    }

    /// Node's `McpProxyExecutor.execute`: the framed MCP call the job
    /// carries, answered with Node's response envelope.
    async fn execute_mcp_proxy(&self, job: &ClaimedRunnerJob) -> RunnerJobResult {
        let base_env = self.base_environment();
        let own_credentials = self.own_credentials(&base_env);
        let context = crate::mcp_proxy::ProxyContext {
            base_env: &base_env,
            own_credentials: &own_credentials,
            stdio_allowlist: &self.config.mcp_stdio_allowlist,
            temp_dir: &self.config.temp_dir,
            egress_allowlist: &self.mcp_egress_allowlist,
            trust_roots: &self.trust_roots,
        };
        crate::mcp_proxy::execute(
            &job.payload,
            job.credential.as_ref(),
            job.timeout_in_ms,
            &context,
        )
        .await
    }

    /// The Runner's own credentials: the key it presents, any dynamically
    /// registered key or ingestion key, and the ones it was started with
    /// (RunnerCredentialRedaction).
    fn own_credentials(&self, base: &BTreeMap<String, String>) -> Vec<String> {
        let dynamic_key = self.dynamic_runner_key.read().clone();
        std::iter::once(self.runner_key.clone())
            .chain(dynamic_key)
            .chain(self.config.ingestion_key.clone())
            .chain(
                RUNNER_OWN_CREDENTIAL_NAMES
                    .iter()
                    .filter_map(|name| base.get(*name).cloned()),
            )
            .filter(|secret| !secret.is_empty())
            .collect()
    }
}

/// Why a job whose step lacks a part it needs is refused before any
/// executor sees it, in Node's words (`prepareStep`): an MCP call or a
/// kubectl step without its instructions, and an SSH step or a Kubernetes
/// step that is no kubectl script, which act on another system, without
/// their instructions or the credential the server resolved for them. A
/// missing credential means the server declined to hand one over: a
/// refusal, never a reason to sign in some other way.
fn missing_part_refusal(job: &ClaimedRunnerJob, step_type: &str) -> Option<String> {
    let has_payload = !job.payload.is_null();
    let has_credential = job
        .credential
        .as_ref()
        .is_some_and(|credential| !credential.is_null());
    let acts_with_credential = match job.step_type {
        RunbookStepType::McpProxy if !has_payload => {
            return Some("MCP proxy job arrived without its request payload.".to_string());
        }
        RunbookStepType::Kubectl if !has_payload => {
            return Some("Kubectl step arrived without its instructions.".to_string());
        }
        RunbookStepType::Ssh => true,
        RunbookStepType::Kubernetes => kubernetes_script(&job.payload).is_none(),
        _ => false,
    };
    (acts_with_credential && !(has_payload && has_credential)).then(|| {
        format!(
            "{step_type} step arrived without its {}.",
            if has_payload {
                "credential"
            } else {
                "instructions"
            }
        )
    })
}

/// A Kubernetes step's kubectl script (`payload.script`), when it has one
/// that is not blank.
fn kubernetes_script(payload: &Value) -> Option<&str> {
    ssh_script(payload)
}

/// Node's `getKubeconfigFromCredential`: the kubeconfig a credential of
/// type `Kubeconfig` carries, else nothing (the Runner's own access).
fn kubeconfig_from_credential(credential: Option<&Value>) -> &str {
    credential
        .filter(|credential| {
            credential.get("credentialType").and_then(Value::as_str) == Some("Kubeconfig")
        })
        .and_then(|credential| credential.get("kubeconfig"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// An SSH step's script (`payload.script`), when it has one that is not blank.
fn ssh_script(payload: &Value) -> Option<&str> {
    payload
        .get("script")
        .and_then(Value::as_str)
        .filter(|script| !script.trim().is_empty())
}

/// Node's `shellQuote` (Common/Types/Runbook/ShellWord.ts): a word of plain
/// characters as it is, anything else in single quotes.
pub(crate) fn shell_quote(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '/');
    if !word.is_empty() && word.chars().all(plain) {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// What an SSH step runs on its machine, as Node's `getSshCommandToRun`
/// (SSHExecutor.ts): a script with bash, quoted once and whole; otherwise
/// the command as it was written (`String(payload.command || "")`).
fn ssh_command_to_run(payload: &Value) -> String {
    match ssh_script(payload) {
        Some(script) => format!("bash -c {}", shell_quote(script)),
        None => js_text(payload.get("command")),
    }
}

/// A value of a job as Node's `String(value || "")` reads it, for the text a
/// step is handed: nothing for a falsy value, a number or `true` as written.
/// A list or an object is no text a step takes, and reads as nothing.
fn js_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) if number.as_f64() != Some(0.0) => number.to_string(),
        Some(Value::Bool(true)) => "true".to_string(),
        _ => String::new(),
    }
}

/// An SSH credential's port, as Node's `Number(credential.port || 22)`:
/// 22 when it has none; `None` when what it has is no port.
fn ssh_port(value: Option<&Value>) -> Option<u16> {
    let text = js_text(value);
    if text.is_empty() {
        return Some(22);
    }
    text.trim().parse::<u16>().ok().filter(|port| *port > 0)
}

/// What the end of an output that was cut says (`TRUNCATED_OUTPUT_MARKER`).
pub(crate) const TRUNCATED_OUTPUT_MARKER: &str = "\n... [output truncated]";

/// `text` cut to at most `max_bytes` bytes of UTF-8, with a line that says it
/// was cut, as Node's `truncateToBytes` (Runner/Utils/OutputTruncation.ts):
/// a character the cut splits is kept as U+FFFD, as Node decodes it.
pub fn truncate_bytes(text: &str, max_bytes: usize) -> String {
    match text.as_bytes().get(..max_bytes) {
        Some(kept) if kept.len() < text.len() => {
            format!("{}{TRUNCATED_OUTPUT_MARKER}", String::from_utf8_lossy(kept))
        }
        _ => text.to_string(),
    }
}
