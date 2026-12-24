//! How the AI agent of a host starts the host's own programs (Node's `HostExecutor`): through
//! `nsenter`, in every namespace of the host's pid 1, once the agent has made sure that pid 1 is
//! the host's and not the init of its own container. On the host itself, in no container, they
//! start as they are.
//!
//! What the agent sees of its host is here too: the kernel, systemd, and the hostname, which is
//! the name it registers under when its settings give none.

use super::{failures, HostProcess};
use crate::health::HealthState;
use crate::posture::{shown_limit, RawProbe};
use crate::resource_ai::{
    await_identity, exec_result_from_capture, host_command_environment, never_ran, redact_output,
    GuardedCommand, ResourceAiConfig, ResourceCommandExecutionResult,
};
use crate::spawn_sandbox::{self, SandboxCapture, SandboxRequest, DEFAULT_SPAWN_PATH};
use ou_config::EnvSource;
use ou_resource_policy::AiResourceType;
use parking_lot::Mutex;
use serde_json::Value;
use std::io;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::watch;
use tracing::{info, warn, Level};

/// The program that enters another process's namespaces, where the agent's image has it.
pub(super) const NSENTER_BINARY: &str = "/usr/bin/nsenter";

/// Every namespace of pid 1 but its user namespace. Nothing after `--` is an option of nsenter.
const NSENTER_NAMESPACE_ARGS: [&str; 8] = [
    "--target", "1", "--mount", "--uts", "--ipc", "--net", "--pid", "--",
];

/// What pid 1 is called in a container, and never on a host.
const CONTAINER_INIT_NAMES: [&str; 8] = [
    "tini",
    "docker-init",
    "catatonit",
    "dumb-init",
    "s6-svscan",
    "oneuptime-agent",
    "sh",
    "bash",
];

/// The programs that only exist where systemd does.
const SYSTEMD_PROGRAMS: [&str; 4] = ["systemctl", "journalctl", "hostnamectl", "timedatectl"];

/// The names of hosts that were never given one.
const SHARED_HOST_NAMES: [&str; 2] = ["localhost", "localhost.localdomain"];

/// The settings that name the host, in the order they are read.
const HOST_NAME_SETTINGS: [&str; 3] = [
    "ONEUPTIME_AI_AGENT_RESOURCE_NAME",
    "RESOURCE_IDENTIFIER",
    "HOST_NAME",
];

/// How long one command of a look may take. A look runs three rounds at most, within
/// [`crate::posture::DEFAULT_PROBE_TIMEOUT`].
const LOOK_COMMAND_LIMIT: Duration = Duration::from_secs(4);

/// How much of a program's own words a result quotes, and how much the AI agent page, which
/// shows 256 characters in all.
const QUOTED_IN_A_RESULT: usize = 160;
const QUOTED_ON_THE_PAGE: usize = 80;

/// What the log and `/status` say while the agent does not know which host it serves.
const NAME_UNKNOWN: &str = "HOST_NAME is not set, and the agent could not read this host's name itself. Set it (or ONEUPTIME_AI_AGENT_RESOURCE_NAME) to the name the host's collector reports.";

/// What the log said last of the host's name: a look a minute says the same thing once.
static LAST_NAME_NOTE: Mutex<String> = Mutex::new(String::new());

/// What the kernel calls `error`, as an operator knows it from other programs.
fn error_name(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "ENOENT".to_string(),
        io::ErrorKind::NotADirectory => "ENOTDIR".to_string(),
        io::ErrorKind::PermissionDenied if error.raw_os_error() == Some(1) => "EPERM".to_string(),
        io::ErrorKind::PermissionDenied => "EACCES".to_string(),
        _ => error.to_string(),
    }
}

/// Why the agent cannot tell whose pid 1 is, from the error it got for its mount namespace.
fn describe_unread_namespace(error: &io::Error) -> String {
    let name = error_name(error);
    match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => format!("this agent cannot see /proc/1/ns/mnt ({name}): the Host AI agent only works on Linux, in a container started with pid: host and privileged: true."),
        io::ErrorKind::PermissionDenied => format!("this agent may not open pid 1's namespaces (/proc/1/ns/mnt: {name}): run its container with privileged: true, as root, on a rootful Docker or Podman engine."),
        _ => format!("this agent could not read /proc/1/ns/mnt ({name}), so it cannot tell whether pid 1 is the host's init: run its container with privileged: true and pid: host."),
    }
}

impl HostProcess {
    /// The mount namespace of a process under `/proc`: two that share it see the same files.
    fn mount_namespace(&self, process: &str) -> io::Result<PathBuf> {
        std::fs::read_link(self.proc_root.join(process).join("ns/mnt"))
    }

    /// The host's own programs, or why none can be started from here, in words that go on from
    /// "Refused by the Host AI agent: " (`describeHostAccessProblem`). Asked before every
    /// command: a container without the settings it needs runs nothing, rather than answer for
    /// the host out of itself.
    pub(crate) fn open(&self) -> Result<HostPrograms, String> {
        if let Some(uid) = self.uid.filter(|uid| *uid != 0) {
            return Err(format!("this agent runs as uid {uid}, and only root can enter the host's namespaces: run its container as root (user: \"0:0\") with privileged: true and pid: host."));
        }
        let of_pid_1 = self
            .mount_namespace("1")
            .map_err(|error| describe_unread_namespace(&error))?;
        let own = self.mount_namespace("self").map_err(|_| "this agent could not read its own mount namespace (/proc/self/ns/mnt), so it cannot tell whether pid 1 is the host's init.".to_string())?;
        if of_pid_1 != own {
            return Ok(HostPrograms {
                nsenter: Some(self.nsenter.clone()),
            });
        }
        // Pid 1 sees the agent's own files: either there is no container, or this is its init.
        let init = self.read_proc_file("1/comm");
        let init = init.trim();
        if self.container_runtime().is_some()
            || self.self_pid == 1
            || CONTAINER_INIT_NAMES.contains(&init)
        {
            let named = if init.is_empty() {
                String::new()
            } else {
                format!(" ({init})")
            };
            return Err(format!("pid 1 is this container's own init{named}, not the host's: the container was started without pid: host, so commands would run inside it. Set pid: host and recreate it."));
        }
        Ok(HostPrograms { nsenter: None })
    }

    /// The name of the host's Linux, read through pid 1's root.
    fn os_name(&self) -> Option<String> {
        ["1/root/etc/os-release", "1/root/usr/lib/os-release"]
            .iter()
            .find_map(|file| parse_os_name(&self.read_proc_file(file)))
    }
}

/// The host's own programs. Only [`HostProcess::open`] makes one, so none is started for a host
/// before the agent knows that it is the host's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostPrograms {
    /// What enters the host's namespaces, or `None` on the host itself.
    nsenter: Option<PathBuf>,
}

impl HostPrograms {
    /// What to start for `program` with `args`, and with which arguments (`buildNsenterArgs`).
    fn command(&self, program: &str, args: &[String]) -> (String, Vec<String>) {
        let args = without_a_pager(program, args);
        match &self.nsenter {
            None => (program.to_string(), args),
            Some(nsenter) => {
                let entering = NSENTER_NAMESPACE_ARGS.into_iter().chain([program]);
                let all = entering.map(str::to_string).chain(args).collect();
                (nsenter.display().to_string(), all)
            }
        }
    }

    async fn capture(&self, program: &str, args: &[String], timeout: Duration) -> SandboxCapture {
        let (binary, args) = self.command(program, args);
        let request = SandboxRequest {
            binary,
            args,
            private_dirs: Vec::new(),
            timeout,
            max_output_bytes: spawn_sandbox::MAX_OUTPUT_BYTES,
        };
        spawn_sandbox::capture(&request, |_| host_command_environment()).await
    }

    /// Runs a command that the guard allowed, on the host. When it fails and there is something
    /// to add to the program's own words, the error says it.
    pub(crate) async fn run(&self, guarded: &GuardedCommand) -> ResourceCommandExecutionResult {
        let program = guarded.program.as_str();
        let timeout = Duration::from_millis(guarded.timeout_in_ms.clamp(1_000, 300_000));
        let captured = self.capture(program, &guarded.args, timeout).await;
        if let Some(problem) = self.entry_problem(program, &captured, QUOTED_IN_A_RESULT) {
            return never_ran(format!("{problem}; the command never ran."));
        }
        let is_out_of_time = captured.timed_out;
        let advice = failures::advice(guarded, &captured);
        let mut result =
            exec_result_from_capture(AiResourceType::Host, program, program, timeout, captured);
        if is_out_of_time {
            let has_printed = result.has_printed();
            result.error = Some(failures::describe_time_limit(guarded, timeout, has_printed));
            return result;
        }
        result.with_advice(advice)
    }

    /// Why `program` never started on the host: `nsenter` is not here, could not enter the host
    /// or found no such program there (`describeNsenterFailure`). `None` once it ran, and on the
    /// host itself. The words have no full stop: a result and the page go on differently.
    fn entry_problem(
        &self,
        program: &str,
        captured: &SandboxCapture,
        quoted: usize,
    ) -> Option<String> {
        let nsenter = self.nsenter.as_ref()?;
        match &captured.spawn_error {
            Some((true, _)) => return Some(format!("nsenter is not installed in this container ({} was not found). Use the oneuptime/resource-ai-agent image, which includes it", nsenter.display())),
            Some((false, problem)) => return Some(format!("Could not start nsenter: {problem}")),
            None => {}
        }
        // Its complaint is the first line, the program printed nothing, and the exit code is
        // nsenter's own.
        let complaint = first_line(&captured.stderr);
        let lower = complaint.to_ascii_lowercase();
        let is_its_own = lower.starts_with("nsenter: ")
            && captured.stdout.trim().is_empty()
            && matches!(captured.exit_code, Some(1 | 126 | 127));
        if !is_its_own {
            return None;
        }
        let no_such_file = lower.contains("no such file or directory");
        // util-linux says "failed to execute df: ...", busybox "can't execute 'df': ...".
        let could_not_execute = ["failed to execute ", "can't execute "]
            .into_iter()
            .find_map(|words| lower.find(words).map(|at| at + words.len()))
            .and_then(|at| complaint.get(at..)?.split_once(": "))
            .map(|(_, reason)| reason);
        Some(match could_not_execute {
            Some(_) if no_such_file => {
                let without_systemd = if SYSTEMD_PROGRAMS.contains(&program) {
                    ", so this host does not seem to run systemd"
                } else {
                    ""
                };
                format!("{program} is not installed on this host (nsenter found no {program} on the host's PATH, {DEFAULT_SPAWN_PATH}){without_systemd}")
            }
            Some(reason) => format!("{program} could not be started on the host ({})", quote(reason, quoted)),
            None if lower.contains("permission denied") || lower.contains("operation not permitted") => format!("nsenter could not enter the host's namespaces ({}): run the agent's container with privileged: true, pid: host and user \"0:0\", on a rootful Docker or Podman engine", quote(complaint, quoted)),
            None if no_such_file => format!("nsenter could not find the host's namespaces ({}): the agent's container needs pid: host on a Linux host", quote(complaint, quoted)),
            None => format!("nsenter failed before {program} ran ({})", quote(complaint, quoted)),
        })
    }

    /// Whether the host has no `program`: another one may answer in its place.
    fn is_missing(&self, captured: &SandboxCapture) -> bool {
        match (&self.nsenter, &captured.spawn_error) {
            (None, Some((not_found, _))) => *not_found,
            (Some(_), None) => {
                let complaint = first_line(&captured.stderr).to_ascii_lowercase();
                captured.exit_code == Some(127)
                    && complaint.starts_with("nsenter: ")
                    && complaint.contains(" execute ")
                    && complaint.contains("no such file or directory")
            }
            _ => false,
        }
    }

    /// Why a command of a look gave no answer (`describeProbeFailure`).
    fn describe_failure(
        &self,
        program: &str,
        command: &str,
        limit: Duration,
        captured: &SandboxCapture,
    ) -> String {
        if let Some(problem) = &captured.setup_error {
            return format!(
                "Could not prepare a private directory under /tmp for {command}: {problem}"
            );
        }
        if let Some(problem) = self.entry_problem(program, captured, QUOTED_ON_THE_PAGE) {
            return format!("{problem}.");
        }
        match &captured.spawn_error {
            Some((true, _)) => return format!("{program} is not installed on this host."),
            Some((false, problem)) => return format!("Could not start {program}: {problem}"),
            None => {}
        }
        if captured.timed_out {
            return format!(
                "The host did not answer {command} within {}: it may be overloaded.",
                shown_limit(limit)
            );
        }
        if captured.signaled {
            return format!("{command} was terminated by a signal.");
        }
        let stderr = redact_output(AiResourceType::Host, program, &captured.stderr);
        let said = quote(
            &spawn_sandbox::last_stderr_line(&stderr),
            QUOTED_ON_THE_PAGE,
        );
        let said = if said.is_empty() {
            said
        } else {
            format!(": {said}")
        };
        let code = captured.exit_code;
        let code = code.map_or_else(|| "?".to_string(), |code| code.to_string());
        format!("{command} failed on the host (exit code {code}{said}).")
    }

    /// The hostname the host's kernel has, as the OpenTelemetry collector reports it: from
    /// `hostname`, or `uname -n` on a host without that program (`readHostname`).
    async fn hostname(&self, limit: Duration) -> Result<String, String> {
        let captured = self.capture("hostname", &[], limit).await;
        if let Some(name) = clean_output(&captured).and_then(parse_hostname) {
            return Ok(name);
        }
        let never_started = captured.setup_error.is_some()
            || captured.timed_out
            || captured.signaled
            || captured.spawn_error.is_some()
            || self.entry_problem("hostname", &captured, 0).is_some();
        if never_started && !self.is_missing(&captured) {
            return Err(self.describe_failure("hostname", "hostname", limit, &captured));
        }
        let captured = self.capture("uname", &["-n".to_string()], limit).await;
        let Some(printed) = clean_output(&captured) else {
            return Err(self.describe_failure("uname", "uname -n", limit, &captured));
        };
        parse_hostname(printed).ok_or_else(|| {
            let printed = quote(first_line(printed), QUOTED_ON_THE_PAGE);
            format!("the host has no usable hostname (uname -n printed \"{printed}\").")
        })
    }
}

/// systemd's programs told to start no pager, before their own arguments, unless the command
/// says so itself (`buildHostProgramArgs`).
fn without_a_pager(program: &str, args: &[String]) -> Vec<String> {
    const NO_PAGER: &str = "--no-pager";
    let mut options = args.iter().take_while(|arg| *arg != "--");
    if !matches!(program, "systemctl" | "journalctl") || options.any(|arg| arg == NO_PAGER) {
        return args.to_vec();
    }
    [NO_PAGER.to_string()]
        .into_iter()
        .chain(args.iter().cloned())
        .collect()
}

/// `text` without the blanks around it, cut at `max` characters.
fn quote(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_string(),
    }
}

/// The first line that says anything, or nothing.
fn first_line(text: &str) -> &str {
    let mut lines = text.lines().map(str::trim);
    lines.find(|line| !line.is_empty()).unwrap_or_default()
}

/// What a program printed that came to its end without an error.
fn clean_output(captured: &SandboxCapture) -> Option<&str> {
    (captured.setup_error.is_none()
        && captured.spawn_error.is_none()
        && !captured.timed_out
        && !captured.signaled
        && captured.exit_code == Some(0))
    .then_some(captured.stdout.as_str())
}

/// The hostname in what `hostname` or `uname -n` printed: one printable word, and not what the
/// kernel says for none.
fn parse_hostname(printed: &str) -> Option<String> {
    let name = first_line(printed);
    let is_a_name =
        !name.is_empty() && name != "(none)" && name.bytes().all(|byte| byte.is_ascii_graphic());
    is_a_name.then(|| name.to_string())
}

/// systemd's version and its build in what `systemctl --version` printed: `systemd 255
/// (255.4-1ubuntu8.4)`.
fn parse_systemd_version(printed: &str) -> Option<(String, Option<String>)> {
    let line = first_line(printed).strip_prefix("systemd ")?;
    let version = line.split_whitespace().next()?;
    if !version.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let build = line
        .split_once('(')
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(build, _)| build.trim().to_string())
        .filter(|build| !build.is_empty());
    Some((version.to_string(), build))
}

/// `PRETTY_NAME` of an os-release file.
fn parse_os_name(text: &str) -> Option<String> {
    let value = text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == "PRETTY_NAME").then(|| value.trim())
    })?;
    let unquoted = ['"', '\'']
        .iter()
        .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote));
    let name = unquoted.unwrap_or(value).trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// What the log should say of the host's `hostname`, and how loudly, unless it is what `last`
/// says it said before: that the agent serves a host of another name, or one that shares its
/// name with every host that was never given one.
fn name_note(
    last: &Mutex<String>,
    config: &ResourceAiConfig,
    env: &EnvSource,
    hostname: &str,
) -> Option<(Level, String)> {
    let served = config.resource_identifier.as_str();
    let (level, note) = if !served.eq_ignore_ascii_case(hostname) {
        let mut settings = HOST_NAME_SETTINGS.into_iter();
        let setting = settings.find(|name| env.get_non_empty(name).is_some());
        let setting = setting.unwrap_or("HOST_NAME");
        (Level::INFO, format!("This agent serves the host \"{served}\" ({setting}), and this host's hostname is \"{hostname}\". That is right only if the OpenTelemetry collector reports host.name \"{served}\" too; otherwise set HOST_NAME to the host.name the collector reports."))
    } else if SHARED_HOST_NAMES.contains(&hostname.to_lowercase().as_str()) {
        (Level::WARN, format!("This host's hostname is \"{hostname}\", a name every unconfigured host shares: hosts with the same name report into the same OneUptime Host. Set a unique hostname (or HOST_NAME on this agent and host.name on the collector)."))
    } else {
        return None;
    };
    let mut last = last.lock();
    if *last == note {
        return None;
    }
    last.clone_from(&note);
    Some((level, note))
}

/// What the agent sees of its host (`probePosture`): whether it can run the host's programs and
/// why not, the kernel, systemd, the hostname and the Linux it is.
pub(crate) async fn probe_posture(config: &ResourceAiConfig, env: &EnvSource) -> RawProbe {
    let host = HostProcess::system();
    let (probe, note) = look(&host, config, env, LOOK_COMMAND_LIMIT, &LAST_NAME_NOTE).await;
    match note {
        Some((Level::WARN, note)) => warn!("{note}"),
        Some((_, note)) => info!("{note}"),
        None => {}
    }
    probe
}

/// One look at `host`, each of its commands given `limit`, and what the log should say of the
/// host's name.
async fn look(
    host: &HostProcess,
    config: &ResourceAiConfig,
    env: &EnvSource,
    limit: Duration,
    last_note: &Mutex<String>,
) -> (RawProbe, Option<(Level, String)>) {
    let mut seen = RawProbe {
        protected_targets: host.protected_targets(&config.protected_targets),
        ..RawProbe::default()
    };
    let mut detail = |name: &str, value: Value| seen.details.push((name.to_string(), value));
    if let Some(runtime) = host.container_runtime() {
        detail("containerRuntime", runtime.as_str().into());
    }
    let programs = match host.open() {
        Ok(programs) => programs,
        Err(problem) => {
            seen.reach_error = Some(capitalized(&problem));
            return (seen, None);
        }
    };
    // Alone, before the others: what does not get in once would not three times.
    let kernel = programs.capture("uname", &["-sr".to_string()], limit).await;
    let Some(printed) = clean_output(&kernel) else {
        seen.reach_error = Some(programs.describe_failure("uname", "uname -sr", limit, &kernel));
        return (seen, None);
    };
    let kernel = match first_line(printed) {
        "" => "Linux".to_string(),
        kernel => kernel.to_string(),
    };
    detail("kernel", kernel.as_str().into());

    let version = ["--version".to_string()];
    let (systemctl, hostname) = tokio::join!(
        programs.capture("systemctl", &version, limit),
        programs.hostname(limit)
    );
    let systemd = clean_output(&systemctl).and_then(parse_systemd_version);
    // Not known when systemctl is there and gave no answer.
    let (has_systemd, tool_version) = match &systemd {
        Some((version, _)) => (true.into(), format!("{kernel} / systemd {version}")),
        None if programs.is_missing(&systemctl) => (false.into(), format!("{kernel} / no systemd")),
        None => (Value::Null, kernel),
    };
    detail("systemd", has_systemd);
    if let Some((version, build)) = systemd {
        detail("systemdVersion", build.unwrap_or(version).into());
    }
    let mut note = None;
    if let Ok(hostname) = hostname {
        let is_the_one_served = config.resource_identifier.eq_ignore_ascii_case(&hostname);
        note = name_note(last_note, config, env, &hostname);
        detail("hostname", hostname.into());
        detail("hostnameMatchesIdentity", is_the_one_served.into());
    }
    if let Some(os) = host.os_name() {
        detail("os", os.into());
    }
    seen.reachable = true;
    seen.tool_version = Some(tool_version);
    (seen, note)
}

/// `text` as the start of a sentence.
fn capitalized(text: &str) -> String {
    let mut rest = text.chars();
    match rest.next() {
        Some(first) => first.to_uppercase().chain(rest).collect(),
        None => String::new(),
    }
}

/// The hostname of `host`, when its programs can be asked.
async fn read_hostname(host: &HostProcess) -> Result<String, String> {
    host.open()?.hostname(LOOK_COMMAND_LIMIT).await
}

/// The name of the host the agent serves when no setting gives one: the one the host's kernel
/// has, which is what the OpenTelemetry collector reports (`resolveResourceIdentifier`). Asked
/// until the host says it; `None` when the agent shuts down first.
pub(crate) async fn await_hostname(
    host: &HostProcess,
    health: &HealthState,
    shutdown: &mut watch::Receiver<bool>,
) -> Option<String> {
    let asked = await_identity(NAME_UNKNOWN, health, shutdown, || read_hostname(host));
    let (hostname, _) = asked.await?;
    info!("HOST_NAME is not set; serving the host \"{hostname}\", which is this host's hostname.");
    Some(hostname)
}

#[cfg(all(test, unix))]
mod tests;
