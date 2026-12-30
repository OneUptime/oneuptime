//! Node's `executeStdio` (Runner/Services/McpProxyExecutor.ts): a stdio
//! MCP server the Runner's allowlist names, started without a shell in its
//! own process group, with a stripped environment and a private home, and
//! spoken to in newline-framed JSON-RPC: `initialize`, then the one
//! operation the call asks for. Its answer, its failure or the timeout ends
//! the call, and the server is stopped as Node stops it.

use std::collections::BTreeMap;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use rand::distributions::{Alphanumeric, DistString};
use rustix::process::{Pid, Signal};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::js_json::{self, js_slice, JsJson};
use crate::kubectl_policy::js_trim;
use crate::mcp_proxy::{
    self, FailureKind, McpError, Operation, ProxyContext, ProxyRequest, StdioSpec,
    STDIO_ALLOWLIST_ENV_VAR,
};

/// The Runner's own variables a stdio server is handed; nothing else of
/// its environment is.
const SAFE_BASE_ENV_NAMES: &[&str] = &[
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SYSTEMROOT",
];
/// How much of the server's stderr is kept, to say why it exited.
const MAX_STDERR_BYTES: usize = 8 * 1024;
/// How long a server that answered is given to exit by itself.
const GRACEFUL_EXIT_WAIT: Duration = Duration::from_millis(100);
/// How long after SIGTERM a server is sent SIGKILL.
const KILL_ESCALATION: Duration = Duration::from_millis(200);
/// Signal names by number, as Node reports how a process ended.
const SIGNAL_NAMES: [&str; 32] = [
    "",
    "SIGHUP",
    "SIGINT",
    "SIGQUIT",
    "SIGILL",
    "SIGTRAP",
    "SIGABRT",
    "SIGBUS",
    "SIGFPE",
    "SIGKILL",
    "SIGUSR1",
    "SIGSEGV",
    "SIGUSR2",
    "SIGPIPE",
    "SIGALRM",
    "SIGTERM",
    "SIGSTKFLT",
    "SIGCHLD",
    "SIGCONT",
    "SIGSTOP",
    "SIGTSTP",
    "SIGTTIN",
    "SIGTTOU",
    "SIGURG",
    "SIGXCPU",
    "SIGXFSZ",
    "SIGVTALRM",
    "SIGPROF",
    "SIGWINCH",
    "SIGIO",
    "SIGPWR",
    "SIGSYS",
];

/// Runs `request` against the stdio server `spec` names, within
/// `timeout_ms`; the operation's result, or why there is none.
pub(crate) async fn run(
    request: &ProxyRequest,
    spec: &StdioSpec,
    timeout_ms: u64,
    context: &ProxyContext<'_>,
) -> Result<JsJson, McpError> {
    if context.stdio_allowlist.is_empty() {
        return Err(McpError::new(
            FailureKind::AddressNotAllowed,
            format!("Stdio MCP execution is disabled on this Runner. Set {STDIO_ALLOWLIST_ENV_VAR} to allowlist approved executables."),
        ));
    }
    if !mcp_proxy::is_stdio_command_allowed(&spec.command, context.stdio_allowlist) {
        return Err(McpError::new(
            FailureKind::AddressNotAllowed,
            format!(
                "Executable \"{}\" is not in this Runner's {STDIO_ALLOWLIST_ENV_VAR} allowlist.",
                spec.command
            ),
        ));
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let home = PrivateHome::create(context.temp_dir)
        .map_err(|error| McpError::new(FailureKind::Other, error.to_string()))?;
    let mut env: BTreeMap<String, String> = SAFE_BASE_ENV_NAMES
        .iter()
        .filter_map(|name| Some((name.to_string(), context.base_env.get(*name)?.clone())))
        .collect();
    env.insert("HOME".to_string(), home.0.to_string_lossy().into_owned());
    env.extend(spec.env.iter().cloned());
    let mut command = Command::new(&spec.command);
    command
        .args(&spec.args)
        .env_clear()
        .envs(&env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    if let Some(dir) = &spec.working_directory {
        command.current_dir(dir);
    }
    let mut child = command
        .spawn()
        .map_err(|error| spawn_failure(spec, &error))?;
    let (outcome, how_to_stop) = converse(request, &mut child, deadline, timeout_ms).await;
    stop(&mut child, how_to_stop).await;
    drop(home);
    outcome
}

/// How Node's executor words a failed spawn that Node's `spawn` reports as
/// an `error` event, by errno (Linux): a missing or unexecutable command,
/// or a Runner out of processes or files.
const SPAWN_ERROR_EVENTS: &[(i32, &str)] = &[
    (2, "Executable \"{command}\" was not found on this Runner."),
    (
        13,
        "Executable \"{command}\" is not executable on this Runner.",
    ),
    (
        11,
        "Could not start stdio MCP server: spawn {command} EAGAIN",
    ),
    (
        23,
        "Could not start stdio MCP server: spawn {command} ENFILE",
    ),
    (
        24,
        "Could not start stdio MCP server: spawn {command} EMFILE",
    ),
];

/// The names of the other errors a spawn can fail with (Linux), which
/// Node's `spawn` throws as `spawn <name>`.
const SPAWN_ERRNO_NAMES: &[(i32, &str)] = &[
    (1, "EPERM"),
    (5, "EIO"),
    (7, "E2BIG"),
    (8, "ENOEXEC"),
    (12, "ENOMEM"),
    (14, "EFAULT"),
    (20, "ENOTDIR"),
    (21, "EISDIR"),
    (22, "EINVAL"),
    (26, "ETXTBSY"),
    (36, "ENAMETOOLONG"),
    (38, "ENOSYS"),
    (40, "ELOOP"),
];

/// Why `spec`'s server could not be started, as Node says it: an `error`
/// event in its executor's words, or what `spawn` threw.
fn spawn_failure(spec: &StdioSpec, error: &std::io::Error) -> McpError {
    let errno = error.raw_os_error().unwrap_or_default();
    let event = SPAWN_ERROR_EVENTS
        .iter()
        .find(|(number, _)| *number == errno)
        .map(|(_, words)| words.replace("{command}", &spec.command));
    match event {
        Some(words) => McpError::new(FailureKind::Unreachable, words),
        None => {
            let name = SPAWN_ERRNO_NAMES
                .iter()
                .find(|(number, _)| *number == errno)
                .map_or(format!("Unknown system error -{errno}"), |(_, name)| {
                    (*name).to_string()
                });
            McpError::new(FailureKind::Other, format!("spawn {name}"))
        }
    }
}

/// The private home a stdio server is handed (`oneuptime-mcp-stdio-*` in
/// the Runner's temporary directory, mode 0700), removed with what is in it
/// once the call is over.
struct PrivateHome(PathBuf);

impl PrivateHome {
    fn create(temp_dir: &Path) -> std::io::Result<Self> {
        let suffix = Alphanumeric.sample_string(&mut rand::thread_rng(), 6);
        let path = temp_dir.join(format!("oneuptime-mcp-stdio-{suffix}"));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for PrivateHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What the server has been asked so far.
enum Phase {
    Initializing,
    Operating,
}

/// The call, as the server's lines settle it.
struct Conversation<'a> {
    request: &'a ProxyRequest,
    phase: Phase,
    outgoing: mpsc::UnboundedSender<String>,
}

/// How a server is stopped once the call is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// It answered: it is given a moment to exit by itself, then SIGTERM.
    Graceful,
    /// It failed the call: SIGTERM now, and again after a moment if it is
    /// still running.
    Terminate,
    /// It may not run on: SIGKILL.
    Kill,
}

/// How a call ended: the result or the failure, and how the server is
/// stopped.
type Settled = (Result<JsJson, McpError>, Stop);

/// A pipe of the server's, read as bytes (a server is started with all
/// three piped).
type Pipe = Option<Box<dyn AsyncRead + Unpin + Send>>;

fn pipe(reader: Option<impl AsyncRead + Unpin + Send + 'static>) -> Pipe {
    reader.map(|reader| Box::new(reader) as Box<dyn AsyncRead + Unpin + Send>)
}

/// What `pipe` gives next into `chunk`: its length, or `None` once the
/// pipe ends or fails.
async fn read_some(pipe: &mut Pipe, chunk: &mut [u8]) -> Option<usize> {
    let read = pipe.as_mut()?.read(chunk).await.ok()?;
    (read > 0).then_some(read)
}

impl Conversation<'_> {
    /// Sends `message` as one line of JSON.
    fn send(&self, message: Vec<(&str, JsJson)>) {
        let message = JsJson::Object(
            message
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        );
        let _ = self
            .outgoing
            .send(format!("{}\n", js_json::json_stringify(&message)));
    }

    /// Sends the JSON-RPC request `id` for `method` with `params`.
    fn ask(&self, id: f64, method: &str, params: JsJson) {
        self.send(vec![
            ("jsonrpc", text("2.0")),
            ("id", JsJson::Number(id)),
            ("method", text(method)),
            ("params", params),
        ]);
    }

    /// One line the server wrote: the call's end, once it settles it.
    fn line(&mut self, line: &str) -> Option<Settled> {
        let trimmed = js_trim(line);
        if trimmed.is_empty() {
            return None;
        }
        let Some(parsed) = js_json::parse(trimmed, mcp_proxy::MAX_ANSWER_DEPTH) else {
            return Some((
                Err(McpError::new(
                    FailureKind::NotAnMcpServer,
                    "The stdio MCP server wrote a non-JSON line to stdout.",
                )),
                Stop::Kill,
            ));
        };
        let messages = match parsed {
            JsJson::Array(items) => items,
            other => vec![other],
        };
        messages.into_iter().find_map(|message| match message {
            JsJson::Object(fields) => self.message(&fields),
            _ => None,
        })
    }

    /// One JSON-RPC message: a request of the server's is answered, and
    /// the answer to the Runner's own request moves the call on.
    fn message(&mut self, fields: &[(String, JsJson)]) -> Option<Settled> {
        let field = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value)
        };
        if let Some(JsJson::String(method)) = field("method") {
            match field("id") {
                None | Some(JsJson::Null) => {}
                Some(id) if method == "ping" => self.send(vec![
                    ("jsonrpc", text("2.0")),
                    ("id", id.clone()),
                    ("result", JsJson::Object(Vec::new())),
                ]),
                Some(id) => self.send(vec![
                    ("jsonrpc", text("2.0")),
                    ("id", id.clone()),
                    (
                        "error",
                        JsJson::Object(vec![
                            ("code".to_string(), JsJson::Number(-32601.0)),
                            ("message".to_string(), text("Method not found")),
                        ]),
                    ),
                ]),
            }
            return None;
        }
        let expected = match self.phase {
            Phase::Initializing => "1",
            Phase::Operating => "2",
        };
        if field("id").map(js_json::js_string).as_deref() != Some(expected) {
            return None;
        }
        if let Some(JsJson::Object(error)) = field("error") {
            return Some((Err(rpc_failure(error)), Stop::Terminate));
        }
        let result = match field("result") {
            Some(JsJson::Object(result)) => Some(JsJson::Object(result.clone())),
            _ => None,
        };
        let Phase::Initializing = self.phase else {
            return Some((
                mcp_proxy::kept_answer(result.unwrap_or(JsJson::Object(Vec::new()))),
                Stop::Graceful,
            ));
        };
        let has_protocol_version = matches!(
            &result,
            Some(JsJson::Object(entries))
                if entries.iter().any(|(key, value)| key == "protocolVersion" && matches!(value, JsJson::String(_)))
        );
        let Some(result) = result.filter(|_| has_protocol_version) else {
            return Some((
                Err(McpError::new(
                    FailureKind::NotAnMcpServer,
                    "The stdio server answered initialize without a protocolVersion.",
                )),
                Stop::Kill,
            ));
        };
        self.send(vec![
            ("jsonrpc", text("2.0")),
            ("method", text("notifications/initialized")),
        ]);
        match self.request.operation {
            Operation::Initialize => return Some((mcp_proxy::kept_answer(result), Stop::Graceful)),
            Operation::Ping => self.ask(2.0, "ping", JsJson::Object(Vec::new())),
            Operation::ListTools => {
                let params = self
                    .request
                    .cursor()
                    .map(|cursor| vec![("cursor".to_string(), JsJson::String(cursor))])
                    .unwrap_or_default();
                self.ask(2.0, "tools/list", JsJson::Object(params));
            }
            Operation::CallTool => self.ask(2.0, "tools/call", self.request.call_params()),
        }
        self.phase = Phase::Operating;
        None
    }
}

fn text(value: &str) -> JsJson {
    JsJson::String(value.to_string())
}

/// The server's JSON-RPC `error`, as Node words it.
fn rpc_failure(error: &[(String, JsJson)]) -> McpError {
    let field = |name: &str| {
        error
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    let rpc_code = match field("code") {
        Some(JsJson::Number(code)) => Some(*code),
        _ => None,
    };
    let message = match field("message") {
        Some(JsJson::String(message)) if !js_trim(message).is_empty() => js_trim(message),
        _ => "Unknown error",
    };
    let code = rpc_code
        .map(|code| format!(" (code {})", js_json::js_number_text(code)))
        .unwrap_or_default();
    McpError {
        kind: FailureKind::ServerError,
        message: format!(
            "The stdio MCP server answered with an error{code}: {}",
            js_slice(message, 500)
        ),
        status: None,
        rpc_code,
    }
}

/// Speaks to the started server until the call settles or `deadline`
/// passes: the outcome, and whether the server is to be killed outright.
async fn converse(
    request: &ProxyRequest,
    child: &mut Child,
    deadline: Instant,
    timeout_ms: u64,
) -> Settled {
    let (outgoing, mut queued) = mpsc::unbounded_channel::<String>();
    let stdin = child.stdin.take();
    let (stdout, stderr) = (pipe(child.stdout.take()), pipe(child.stderr.take()));
    // Written apart from the reading, so a server that reads slowly never
    // stops the Runner reading it. A write the server does not take is not
    // the call's failure: the server's exit, or the timeout, says what
    // happened. The server's stdin closes once the call is over.
    tokio::spawn(async move {
        let Some(mut stdin) = stdin else { return };
        while let Some(line) = queued.recv().await {
            let _ = stdin.write_all(line.as_bytes()).await;
        }
    });
    let mut conversation = Conversation {
        request,
        phase: Phase::Initializing,
        outgoing,
    };
    conversation.ask(1.0, "initialize", request.initialize_params());
    let timed_out = || {
        (
            Err(McpError::new(
                FailureKind::TimedOut,
                format!("Stdio MCP server did not answer within {timeout_ms} ms."),
            )),
            Stop::Kill,
        )
    };
    let stderr_task = tokio::spawn(read_capped(stderr, MAX_STDERR_BYTES));
    let read = tokio::time::timeout_at(
        deadline,
        read_answer(&mut conversation, stdout, request.max_response_bytes),
    )
    .await;
    let rest = match read {
        Err(_) => return timed_out(),
        Ok(Ok(settled)) => return settled,
        Ok(Err(rest)) => rest,
    };
    // The server closed its stdout without answering: what it wrote last,
    // then how it exited, once it has.
    if let Some(settled) = conversation.line(&String::from_utf8_lossy(&rest)) {
        return settled;
    }
    let exited = tokio::time::timeout_at(deadline, async {
        let stderr = stderr_task.await.unwrap_or_default();
        (child.wait().await, stderr)
    })
    .await;
    let Ok((status, stderr)) = exited else {
        return timed_out();
    };
    let excerpt = String::from_utf8_lossy(&stderr);
    let excerpt = js_slice(js_trim(&excerpt), 300);
    // `wait` does not fail for a child of the Runner's own.
    let how = exit_words(status.unwrap_or_default());
    let ending = if excerpt.is_empty() {
        ".".to_string()
    } else {
        format!(": {excerpt}")
    };
    (
        Err(McpError::new(
            FailureKind::Unreachable,
            format!("The stdio MCP server exited before answering ({how}){ending}"),
        )),
        Stop::Terminate,
    )
}

/// Reads the server's stdout line by line until a line settles the call
/// (`Ok`), or the server closes it (`Err` with what is left of its last
/// line); more than `max_bytes` of it settles the call as too large.
async fn read_answer(
    conversation: &mut Conversation<'_>,
    mut stdout: Pipe,
    max_bytes: usize,
) -> Result<Settled, Vec<u8>> {
    let mut pending: Vec<u8> = Vec::new();
    let mut received = 0usize;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let Some(read) = read_some(&mut stdout, &mut chunk).await else {
            return Err(pending);
        };
        received += read;
        if received > max_bytes {
            return Ok((
                Err(McpError::new(
                    FailureKind::TooLarge,
                    format!(
                        "The stdio MCP server sent more than {} KB in one answer, more than OneUptime reads.",
                        mcp_proxy::kilobytes(max_bytes)
                    ),
                )),
                Stop::Kill,
            ));
        }
        pending.extend_from_slice(&chunk[..read]);
        while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            if let Some(settled) = conversation.line(&String::from_utf8_lossy(&line[..end])) {
                return Ok(settled);
            }
        }
    }
}

/// The first `max_bytes` of what `reader` gives until it ends.
async fn read_capped(mut reader: Pipe, max_bytes: usize) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = vec![0u8; 8 * 1024];
    while let Some(read) = read_some(&mut reader, &mut chunk).await {
        let room = max_bytes.saturating_sub(kept.len()).min(read);
        kept.extend_from_slice(&chunk[..room]);
    }
    kept
}

/// How a process ended, as Node words it: its exit code or its signal. A
/// signal Node has no name for is named by its number, where Node says
/// "exit code 0".
fn exit_words(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exit code {code}"),
        (None, signal) => {
            let number = signal.unwrap_or_default();
            let name = usize::try_from(number)
                .ok()
                .and_then(|at| SIGNAL_NAMES.get(at))
                .filter(|name| !name.is_empty())
                .map_or_else(|| number.to_string(), |name| (*name).to_string());
            format!("signal {name}")
        }
    }
}

/// Stops the server once the call is over, as Node's `finally` does (its
/// stdin closes with the conversation): one still running is killed
/// outright, or sent SIGTERM and waited on before escalating to SIGKILL
/// while the child is still unreaped (preventing PID/PGID reuse races).
async fn stop(child: &mut Child, stop: Stop) {
    let Some(group) = child.id() else { return };
    match stop {
        Stop::Kill => {
            signal_group(group, Signal::KILL);
            let _ = child.kill().await;
        }
        Stop::Terminate => {
            terminate_and_reap(child, group).await;
        }
        Stop::Graceful => {
            if tokio::time::timeout(GRACEFUL_EXIT_WAIT, child.wait())
                .await
                .is_err()
            {
                terminate_and_reap(child, group).await;
            }
        }
    }
}

/// Sends SIGTERM to the child's process group and waits up to
/// [`KILL_ESCALATION`] for the child to exit before escalating to SIGKILL.
/// Because `child` is not reaped until `child.wait()` completes, its PID
/// and process group cannot be recycled before any escalated SIGKILL.
async fn terminate_and_reap(child: &mut Child, group: u32) {
    signal_group(group, Signal::TERM);
    if tokio::time::timeout(KILL_ESCALATION, child.wait())
        .await
        .is_err()
    {
        signal_group(group, Signal::KILL);
        let _ = child.kill().await;
    }
}

/// `process.kill(-group, signal)`, sent directly via safe `rustix` without
/// spawning a shell subprocess.
fn signal_group(group: u32, signal: Signal) {
    if let Some(pgid) = i32::try_from(group).ok().and_then(Pid::from_raw) {
        let _ = rustix::process::kill_process_group(pgid, signal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stop_terminate_reaps_prompt_exit_without_waiting_for_kill_escalation(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Use `/bin/sh` with an empty PATH so `bash` is unreachable: signaling must
        // work purely through safe `rustix::process::kill_process_group`.
        let mut child = Command::new("/bin/sh")
            .args(["-c", "trap 'exit 0' TERM; while true; do sleep 0.05; done"])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;

        // Wait briefly so `/bin/sh` installs its TERM trap before we signal it.
        tokio::time::sleep(Duration::from_millis(40)).await;
        let started = Instant::now();
        stop(&mut child, Stop::Terminate).await;
        let elapsed = started.elapsed();

        assert!(
            child.id().is_none(),
            "child must already be reaped when stop() returns"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "prompt SIGTERM exit should return quickly without waiting for escalation, took {elapsed:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn stop_terminate_escalates_to_sigkill_for_entire_process_group_without_bash(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempfile::TempDir::new()?;
        let child_pid_file = tmp.path().join("bg.pid");
        let script = format!(
            "trap '' TERM; sleep 60 & echo $! > '{}'; while true; do sleep 0.05; done",
            child_pid_file.display()
        );
        let mut child = Command::new("/bin/sh")
            .args(["-c", &script])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;

        // Wait until the background grandchild PID has been written.
        let deadline = Instant::now() + Duration::from_secs(5);
        let bg_pid: i32 = loop {
            if let Ok(text) = std::fs::read_to_string(&child_pid_file) {
                if let Ok(pid) = text.trim().parse::<i32>() {
                    break pid;
                }
            }
            assert!(Instant::now() < deadline, "timed out waiting for bg.pid");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };

        stop(&mut child, Stop::Terminate).await;
        assert!(
            child.id().is_none(),
            "stubborn child must be reaped after SIGKILL escalation"
        );

        // Verify the background grandchild in the same process group was killed too.
        let check_deadline = Instant::now() + Duration::from_secs(5);
        let bg_gone = loop {
            let alive = Pid::from_raw(bg_pid)
                .is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok());
            if !alive {
                break true;
            }
            if Instant::now() >= check_deadline {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert!(
            bg_gone,
            "grandchild pid {bg_pid} outlived its process group"
        );
        Ok(())
    }
}
