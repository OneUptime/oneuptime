//! How a global Runner keeps one project's JavaScript step from another, decided once and said
//! on its heartbeat (Node's `SandboxIdentity`, `SandboxNetwork`, `JavaScriptSandbox.getDecision`,
//! `toSandboxReport` and `logSandboxDecision`, and `Common/Types/Runner/GlobalRunnerSandbox`).
//!
//! Each step runs in a process of its own ([`crate::js_step_process`]). Two things keep code
//! that got out of a step's interpreter from the Runner and from every other project, and each
//! depends on the container the Runner runs in:
//!
//! - a user of its own for the step's process: the image's launcher switches to one where the
//!   container lets it (not with no-new-privileges, Kubernetes' `allowPrivilegeEscalation: false`,
//!   or `SETUID` and `SETGID` dropped). Without it, the step runs as the Runner's own user.
//! - no network for the step's process: the image's no-network filter (a seccomp filter) lets it
//!   open no socket, where the kernel lets a process filter its system calls. Without it, the
//!   step's process shares the Runner's network. Its HTTP goes through the Runner either way, to
//!   public addresses only.
//!
//! The Runner decides both once, with each program's own `check`, says so once in its log, and
//! says what it decided on every heartbeat, in its `hostInfo` under
//! [`GLOBAL_RUNNER_SANDBOX_HOST_INFO_KEY`], so the Admin Dashboard's Global Runners page can say,
//! under the Runner's status, when a step gets less than both, and what to change.
//!
//! A step's process runs beside its standard streams alone. Node's launcher closed whatever else
//! the Runner had inherited; this one cannot close a descriptor it does not own without `unsafe`,
//! so while the Runner holds one it inherited without close-on-exec it runs no step, and says
//! which and what to change - in its log, on its heartbeat and on each step (#15699).

use ou_js_step_sandbox::exit;
use ou_js_step_sandbox::identity::{SANDBOX_IDENTITY_MAX, SANDBOX_IDENTITY_MIN};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// Where a heartbeat's `hostInfo` says how the Runner keeps its steps apart
/// (`GLOBAL_RUNNER_SANDBOX_HOST_INFO_KEY`).
pub const GLOBAL_RUNNER_SANDBOX_HOST_INFO_KEY: &str = "javaScriptSandbox";

/// How long a program's `check` may take (`LAUNCHER_CALL_TIMEOUT_MS`).
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// Why a step does not get a user of its own: the container forbids switching users
/// (`NO_PRIVILEGE_REASON`).
pub const NO_PRIVILEGE_REASON: &str = "the container does not let the Runner switch users (no-new-privileges is set, Kubernetes' allowPrivilegeEscalation is false, or the SETUID and SETGID capabilities are dropped)";

/// The same: no launcher (`LAUNCHER_MISSING_REASON`).
pub const LAUNCHER_MISSING_REASON: &str = "the JavaScript sandbox launcher is not installed (a Runner run from its sources rather than its image)";

/// The same: the Runner's user may not run the launcher (`LAUNCHER_NOT_RUNNABLE_REASON`).
pub const LAUNCHER_NOT_RUNNABLE_REASON: &str = "the Runner's user may not run the JavaScript sandbox launcher (the Runner runs as a user outside the image's node group)";

/// What a Runner whose steps cannot get a user of their own is told to change
/// (`OWN_USER_REMEDY`).
pub const OWN_USER_REMEDY: &str = "To give each step a user of its own, run the Runner's image as its own user (node, 1000) and let it switch users: keep allowPrivilegeEscalation and no-new-privileges at their defaults and the SETUID and SETGID capabilities in the container, as the Helm chart's globalRunner and Docker Compose's global-runner do unless a security context of your own says otherwise.";

/// Why a step's process shares the Runner's network: no seccomp (`NO_SECCOMP_REASON`).
pub const NO_SECCOMP_REASON: &str = "the kernel or the container's seccomp profile does not let a process filter its own system calls (seccomp)";

/// The same: no filter (`NO_NETWORK_FILTER_MISSING_REASON`).
pub const NO_NETWORK_FILTER_MISSING_REASON: &str = "the JavaScript sandbox's network filter is not installed (a Runner run from its sources rather than its image)";

/// What a Runner whose steps share its network is told to change (`NO_NETWORK_REMEDY`).
pub const NO_NETWORK_REMEDY: &str = "Each step's HTTP still goes through this Runner, to public addresses only, but code that got out of a step's sandbox could reach what this container reaches. To keep each step off the network, run the Runner's image with a seccomp profile that lets a process filter its own system calls, as Docker's default profile and Kubernetes' RuntimeDefault do.";

/// A step was refused because every sandbox user is taken (`SandboxIdentityPool.acquire`).
pub const ALL_SANDBOX_USERS_IN_USE_MESSAGE: &str = "Every JavaScript sandbox user is in use, so this step was not run. Try again once a step has finished.";

/// Where a global Runner finds the programs that keep its steps apart, and the users its steps
/// take turns at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepSandboxPrograms {
    /// The launcher (`javascript-sandbox`); none, and no step gets a user of its own.
    pub launcher: Option<PathBuf>,
    /// The no-network filter (`javascript-sandbox-no-network`); none, and every step's process
    /// shares the Runner's network.
    pub no_network: Option<PathBuf>,
    /// The users the steps run as: Node's, or a narrower range a test keeps to itself.
    pub identities: RangeInclusive<u32>,
}

impl StepSandboxPrograms {
    /// The programs where the Runner's image installs them.
    pub fn of_image() -> Self {
        Self {
            launcher: Some(PathBuf::from(ou_js_step_sandbox::LAUNCHER_PATH)),
            no_network: Some(PathBuf::from(ou_js_step_sandbox::NO_NETWORK_PATH)),
            identities: SANDBOX_IDENTITY_MIN..=SANDBOX_IDENTITY_MAX,
        }
    }

    /// None of them, as for a Runner run from its sources: each step in a process of its own, as
    /// the Runner's user, on its network.
    #[cfg(any(test, feature = "testkit"))]
    pub fn none() -> Self {
        Self {
            launcher: None,
            no_network: None,
            identities: SANDBOX_IDENTITY_MIN..=SANDBOX_IDENTITY_MAX,
        }
    }
}

/// Why a step's process runs as the Runner's own user (`GlobalRunnerStepUserReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepUserReason {
    /// The container forbids switching users.
    NoPrivilege,
    /// The Runner runs as a user outside its image's group (`not-in-node-group`).
    NotInNodeGroup,
    /// No launcher: a Runner run from its sources, not its image.
    NotInstalled,
    /// The launcher's check failed some other way; the Runner's log says how.
    CheckFailed,
}

impl StepUserReason {
    /// The reason as the heartbeat says it.
    pub fn code(self) -> &'static str {
        match self {
            Self::NoPrivilege => "no-privilege",
            Self::NotInNodeGroup => "not-in-node-group",
            Self::NotInstalled => "not-installed",
            Self::CheckFailed => "check-failed",
        }
    }
}

/// Who a step's process runs as (`SandboxIsolationDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepUser {
    /// A user of its own, which no other running step holds.
    OwnUser,
    /// The Runner's own user, in a process of its own, for `reason`, said in the log as `detail`.
    RunnerUser {
        /// Why, as the heartbeat says it.
        reason: StepUserReason,
        /// Why, as the log says it.
        detail: String,
    },
}

/// Why a step's process shares the Runner's network (`GlobalRunnerStepNetworkReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepNetworkReason {
    /// The kernel, or the container's seccomp profile, lets no process filter its own calls.
    NoSeccomp,
    /// No filter: a Runner run from its sources, not its image.
    NotInstalled,
    /// The filter's check failed some other way; the Runner's log says how.
    CheckFailed,
}

impl StepNetworkReason {
    /// The reason as the heartbeat says it.
    pub fn code(self) -> &'static str {
        match self {
            Self::NoSeccomp => "no-seccomp",
            Self::NotInstalled => "not-installed",
            Self::CheckFailed => "check-failed",
        }
    }
}

/// What a step's process may reach by itself (`SandboxNetworkDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepNetwork {
    /// Nothing: it may open no socket of any kind.
    None,
    /// What the Runner's container reaches, for `reason`, said in the log as `detail`.
    Shared {
        /// Why, as the heartbeat says it.
        reason: StepNetworkReason,
        /// Why, as the log says it.
        detail: String,
    },
}

/// How the Runner keeps its steps apart, decided once (`SandboxDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxDecision {
    /// Who a step's process runs as.
    pub user: StepUser,
    /// What it may reach by itself.
    pub network: StepNetwork,
    /// The descriptors the Runner's own process inherited without close-on-exec, which every
    /// process it starts inherits too ([`inherited_descriptors`]): while there is one, no
    /// JavaScript step runs, since a step's process runs beside its standard streams alone.
    pub inherited_descriptors: Vec<u32>,
}

/// O_CLOEXEC, as `/proc/<pid>/fdinfo` says a descriptor is closed on exec (proc(5)).
const FDINFO_CLOSE_ON_EXEC: u32 = 0o2_000_000;

/// Whether a descriptor `fdinfo` describes is closed on exec: its `flags:` line, in octal,
/// holds O_CLOEXEC. None when it says no flags.
pub fn is_close_on_exec(fdinfo: &str) -> Option<bool> {
    let flags = fdinfo
        .lines()
        .find_map(|line| line.strip_prefix("flags:"))?
        .trim();
    u32::from_str_radix(flags, 8)
        .ok()
        .map(|flags| flags & FDINFO_CLOSE_ON_EXEC != 0)
}

/// The descriptors past its standard streams this process would hand down to every process it
/// starts: those open without close-on-exec, as `/proc/self/fdinfo` says (#15699). This server
/// opens every one of its own close-on-exec, so one without it was inherited from whatever
/// started the Runner. Node's launcher closed them before a step ran; without `unsafe`, this
/// one cannot close a descriptor it does not own, so it tells instead. None but on Linux.
pub fn inherited_descriptors() -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir("/proc/self/fd") else {
        return Vec::new();
    };
    let mut inherited: Vec<u32> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|fd| *fd > 2)
        .filter(|fd| {
            std::fs::read_to_string(format!("/proc/self/fdinfo/{fd}"))
                .ok()
                .and_then(|fdinfo| is_close_on_exec(&fdinfo))
                == Some(false)
        })
        .collect();
    inherited.sort_unstable();
    inherited
}

/// What a step is refused with, and what the Runner's log says, while the Runner holds
/// `descriptors` it inherited (#15699).
pub fn inherited_descriptors_detail(descriptors: &[u32]) -> String {
    let listed: Vec<String> = descriptors.iter().map(ToString::to_string).collect();
    format!(
        "this Runner's process holds file descriptors it inherited without close-on-exec ({}), and a JavaScript step's process runs beside its standard streams alone. {INHERITED_DESCRIPTORS_REMEDY}",
        listed.join(", ")
    )
}

/// What to change when the Runner inherited descriptors.
pub const INHERITED_DESCRIPTORS_REMEDY: &str = "Start the Runner from a process that hands it none, as Docker and Kubernetes start it, or have that process mark them close-on-exec.";

impl SandboxDecision {
    /// Whether each step's process runs as a user of its own.
    pub fn own_user(&self) -> bool {
        self.user == StepUser::OwnUser
    }

    /// Whether each step's process may open no socket.
    pub fn no_network(&self) -> bool {
        self.network == StepNetwork::None
    }

    /// The decision as the heartbeat says it (`toSandboxReport`): who a step's process runs as,
    /// what it may reach, and why when it gets less than a user of its own and no network; and
    /// the descriptors that keep every step from running, when there are any.
    pub fn report(&self) -> Value {
        let mut report = Map::new();
        if !self.inherited_descriptors.is_empty() {
            report.insert(
                "inheritedDescriptors".to_string(),
                json!(self.inherited_descriptors),
            );
        }
        match &self.user {
            StepUser::OwnUser => {
                report.insert("user".to_string(), json!("own-user"));
            }
            StepUser::RunnerUser { reason, .. } => {
                report.insert("user".to_string(), json!("runner-user"));
                report.insert("userReason".to_string(), json!(reason.code()));
            }
        }
        match &self.network {
            StepNetwork::None => {
                report.insert("network".to_string(), json!("none"));
            }
            StepNetwork::Shared { reason, .. } => {
                report.insert("network".to_string(), json!("shared"));
                report.insert("networkReason".to_string(), json!(reason.code()));
            }
        }
        Value::Object(report)
    }

    /// What the Runner's log says of the decision, once (`logSandboxDecision`): each line, and
    /// whether it is a warning.
    pub fn log_lines(&self) -> Vec<(bool, String)> {
        let mut lines = Vec::new();
        if !self.inherited_descriptors.is_empty() {
            lines.push((
                true,
                format!(
                    "JavaScript steps cannot run: {}",
                    inherited_descriptors_detail(&self.inherited_descriptors)
                ),
            ));
        }
        if self.own_user() && self.no_network() {
            lines.push((false, "JavaScript steps run each in a process of its own, as a user of its own, with no network and none of this Runner's environment or files.".to_string()));
            return lines;
        }
        if let StepUser::RunnerUser { detail, .. } = &self.user {
            lines.push((true, format!("JavaScript steps run each in a process of its own, with none of this Runner's environment, but as this Runner's own user: {detail}. {OWN_USER_REMEDY}")));
        }
        match &self.network {
            StepNetwork::None => lines.push((false, "JavaScript steps run each with no network: their processes may open no socket, and this Runner makes their HTTP requests, to public addresses only.".to_string())),
            StepNetwork::Shared { detail, .. } => lines.push((true, format!("JavaScript steps' processes share this Runner's network: {detail}. {NO_NETWORK_REMEDY}"))),
        }
        lines
    }

    /// Says the decision in the Runner's log.
    pub fn log(&self) {
        for (is_warning, line) in self.log_lines() {
            if is_warning {
                tracing::warn!("{line}");
            } else {
                tracing::info!("{line}");
            }
        }
    }
}

/// What a program's `check` answered (`LauncherCallResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckAnswer {
    /// It ran and exited with this code.
    Exited(i32),
    /// It is not there (`ENOENT`).
    NotFound,
    /// This process may not run it (`EACCES`).
    NotRunnable,
    /// It could not be run, for this reason.
    CouldNotRun(String),
    /// It was killed, or did not answer within [`CHECK_TIMEOUT`].
    DidNotFinish,
}

impl CheckAnswer {
    /// How a failed check is said in the log: its exit code, or what kept it from one.
    fn said(&self) -> String {
        match self {
            Self::Exited(code) => format!("exit code {code}"),
            Self::NotFound => "ENOENT".to_string(),
            Self::NotRunnable => "EACCES".to_string(),
            Self::CouldNotRun(reason) => reason.clone(),
            Self::DidNotFinish => "it did not finish".to_string(),
        }
    }
}

/// Whether a step gets a user of its own here: what the launcher's check says, or why it is not
/// asked (`decideSandboxIsolation`). `installed` says whether the launcher's file is there.
pub fn decide_user(installed: bool, answer: &CheckAnswer) -> StepUser {
    let runner_user =
        |reason: StepUserReason, detail: String| StepUser::RunnerUser { reason, detail };
    if !cfg!(target_os = "linux") || !installed {
        return runner_user(
            StepUserReason::NotInstalled,
            LAUNCHER_MISSING_REASON.to_string(),
        );
    }
    match answer {
        CheckAnswer::Exited(0) => StepUser::OwnUser,
        CheckAnswer::NotRunnable => runner_user(
            StepUserReason::NotInNodeGroup,
            LAUNCHER_NOT_RUNNABLE_REASON.to_string(),
        ),
        CheckAnswer::NotFound => runner_user(
            StepUserReason::NotInstalled,
            LAUNCHER_MISSING_REASON.to_string(),
        ),
        CheckAnswer::Exited(code) if *code == i32::from(exit::NO_PRIVILEGE) => {
            runner_user(StepUserReason::NoPrivilege, NO_PRIVILEGE_REASON.to_string())
        }
        other => runner_user(
            StepUserReason::CheckFailed,
            format!(
                "the JavaScript sandbox launcher's check failed ({})",
                other.said()
            ),
        ),
    }
}

/// Whether a step's process can be kept off the network here: what the filter's own check
/// says, or why it is not asked (`decideSandboxNetwork`).
pub fn decide_network(installed: bool, answer: &CheckAnswer) -> StepNetwork {
    let shared = |reason: StepNetworkReason, detail: String| StepNetwork::Shared { reason, detail };
    if !cfg!(target_os = "linux") || !installed {
        return shared(
            StepNetworkReason::NotInstalled,
            NO_NETWORK_FILTER_MISSING_REASON.to_string(),
        );
    }
    match answer {
        CheckAnswer::Exited(0) => StepNetwork::None,
        CheckAnswer::NotFound => shared(
            StepNetworkReason::NotInstalled,
            NO_NETWORK_FILTER_MISSING_REASON.to_string(),
        ),
        CheckAnswer::Exited(code) if *code == i32::from(exit::NO_FILTER) => {
            shared(StepNetworkReason::NoSeccomp, NO_SECCOMP_REASON.to_string())
        }
        other => shared(
            StepNetworkReason::CheckFailed,
            format!(
                "the JavaScript sandbox's network filter's check failed ({})",
                other.said()
            ),
        ),
    }
}

/// Runs `program check`, with no environment, in `/`, for at most [`CHECK_TIMEOUT`]
/// (`callLauncher`).
pub async fn call_check(program: &Path) -> CheckAnswer {
    let mut command = tokio::process::Command::new(program);
    command
        .arg("check")
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return match error.kind() {
                std::io::ErrorKind::NotFound => CheckAnswer::NotFound,
                std::io::ErrorKind::PermissionDenied => CheckAnswer::NotRunnable,
                _ => CheckAnswer::CouldNotRun(error.to_string()),
            }
        }
    };
    match tokio::time::timeout(CHECK_TIMEOUT, child.wait()).await {
        Ok(Ok(status)) => status
            .code()
            .map_or(CheckAnswer::DidNotFinish, CheckAnswer::Exited),
        Ok(Err(error)) => CheckAnswer::CouldNotRun(error.to_string()),
        Err(_) => {
            let _ = child.kill().await;
            CheckAnswer::DidNotFinish
        }
    }
}

/// Decides how the steps are kept apart, both checks at once (`JavaScriptSandbox.getDecision`).
pub async fn decide(programs: &StepSandboxPrograms) -> SandboxDecision {
    let ask = |program: Option<PathBuf>| async move {
        match program.filter(|program| program.is_file()) {
            Some(program) => (true, call_check(&program).await),
            None => (false, CheckAnswer::NotFound),
        }
    };
    let ((launcher_installed, launcher), (filter_installed, filter)) = tokio::join!(
        ask(programs.launcher.clone()),
        ask(programs.no_network.clone())
    );
    SandboxDecision {
        user: decide_user(launcher_installed, &launcher),
        network: decide_network(filter_installed, &filter),
        inherited_descriptors: inherited_descriptors(),
    }
}

/// The users the steps run as (`SandboxIdentityPool`). Each running step holds one no other step
/// holds; when the step ends, whatever its user left running is killed (the launcher's `reap`)
/// before the number goes to another step, and a number that still has a live process is never
/// given out again.
#[derive(Debug)]
pub struct SandboxIdentityPool {
    range: RangeInclusive<u32>,
    state: Mutex<PoolState>,
}

#[derive(Debug, Default)]
struct PoolState {
    in_use: BTreeSet<u32>,
    quarantined: BTreeSet<u32>,
    next: Option<u32>,
}

impl SandboxIdentityPool {
    /// A pool of the users in `range`.
    pub fn new(range: RangeInclusive<u32>) -> Self {
        Self {
            range,
            state: Mutex::new(PoolState::default()),
        }
    }

    /// A user no running step holds and none is kept from, in turn
    /// ([`ALL_SANDBOX_USERS_IN_USE_MESSAGE`] when none is left).
    pub fn acquire(&self) -> Result<u32, &'static str> {
        let (min, max) = (*self.range.start(), *self.range.end());
        if min > max {
            return Err(ALL_SANDBOX_USERS_IN_USE_MESSAGE);
        }
        let mut state = self.state.lock();
        let mut next = state
            .next
            .filter(|next| self.range.contains(next))
            .unwrap_or(min);
        for _ in min..=max {
            let uid = next;
            next = if uid >= max { min } else { uid + 1 };
            if state.in_use.contains(&uid) || state.quarantined.contains(&uid) {
                continue;
            }
            state.in_use.insert(uid);
            state.next = Some(next);
            return Ok(uid);
        }
        state.next = Some(next);
        Err(ALL_SANDBOX_USERS_IN_USE_MESSAGE)
    }

    /// The step that held `uid` is over and its user reaped: `still_alive` says whether the user
    /// still has a process, which keeps the number from every other step.
    pub fn finish(&self, uid: u32, still_alive: bool) {
        let mut state = self.state.lock();
        if still_alive {
            state.quarantined.insert(uid);
        }
        state.in_use.remove(&uid);
    }

    /// How many users running steps hold.
    #[cfg(any(test, feature = "testkit"))]
    pub fn active_count(&self) -> usize {
        self.state.lock().in_use.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl SandboxIdentityPool {
        /// Whether no step will run as `uid` again.
        fn is_quarantined(&self, uid: u32) -> bool {
            self.state.lock().quarantined.contains(&uid)
        }
    }

    #[test]
    fn a_step_gets_a_user_of_its_own_only_where_the_launchers_check_passes() {
        assert_eq!(
            decide_user(true, &CheckAnswer::Exited(0)),
            StepUser::OwnUser
        );
        let reason = |user: StepUser| match user {
            StepUser::OwnUser => None,
            StepUser::RunnerUser { reason, detail } => Some((reason, detail)),
        };
        assert_eq!(
            reason(decide_user(true, &CheckAnswer::Exited(71))),
            Some((StepUserReason::NoPrivilege, NO_PRIVILEGE_REASON.to_string()))
        );
        assert_eq!(
            reason(decide_user(true, &CheckAnswer::NotRunnable)),
            Some((
                StepUserReason::NotInNodeGroup,
                LAUNCHER_NOT_RUNNABLE_REASON.to_string()
            ))
        );
        for missing in [
            decide_user(false, &CheckAnswer::Exited(0)),
            decide_user(true, &CheckAnswer::NotFound),
        ] {
            assert_eq!(
                reason(missing),
                Some((
                    StepUserReason::NotInstalled,
                    LAUNCHER_MISSING_REASON.to_string()
                ))
            );
        }
        assert_eq!(
            reason(decide_user(true, &CheckAnswer::Exited(70))),
            Some((
                StepUserReason::CheckFailed,
                "the JavaScript sandbox launcher's check failed (exit code 70)".to_string()
            ))
        );
        assert_eq!(
            reason(decide_user(true, &CheckAnswer::DidNotFinish)).map(|(_, detail)| detail),
            Some("the JavaScript sandbox launcher's check failed (it did not finish)".to_string())
        );
    }

    #[test]
    fn a_steps_process_is_off_the_network_only_where_the_filters_check_passes() {
        assert_eq!(
            decide_network(true, &CheckAnswer::Exited(0)),
            StepNetwork::None
        );
        let reason = |network: StepNetwork| match network {
            StepNetwork::None => None,
            StepNetwork::Shared { reason, detail } => Some((reason, detail)),
        };
        assert_eq!(
            reason(decide_network(true, &CheckAnswer::Exited(72))),
            Some((StepNetworkReason::NoSeccomp, NO_SECCOMP_REASON.to_string()))
        );
        assert_eq!(
            reason(decide_network(false, &CheckAnswer::Exited(0))).map(|(reason, _)| reason),
            Some(StepNetworkReason::NotInstalled)
        );
        assert_eq!(
            reason(decide_network(true, &CheckAnswer::Exited(70))),
            Some((
                StepNetworkReason::CheckFailed,
                "the JavaScript sandbox's network filter's check failed (exit code 70)".to_string()
            ))
        );
    }

    #[test]
    fn the_heartbeat_says_what_a_step_gets_and_why_it_gets_less() {
        let both = SandboxDecision {
            user: StepUser::OwnUser,
            network: StepNetwork::None,
            inherited_descriptors: Vec::new(),
        };
        assert_eq!(
            both.report(),
            json!({ "user": "own-user", "network": "none" })
        );
        assert_eq!(both.log_lines().len(), 1);
        assert!(!both.log_lines()[0].0);

        let neither = SandboxDecision {
            user: StepUser::RunnerUser {
                reason: StepUserReason::NoPrivilege,
                detail: NO_PRIVILEGE_REASON.to_string(),
            },
            network: StepNetwork::Shared {
                reason: StepNetworkReason::NoSeccomp,
                detail: NO_SECCOMP_REASON.to_string(),
            },
            inherited_descriptors: Vec::new(),
        };
        assert_eq!(
            neither.report(),
            json!({
                "user": "runner-user",
                "userReason": "no-privilege",
                "network": "shared",
                "networkReason": "no-seccomp",
            })
        );
        let lines = neither.log_lines();
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|(is_warning, _)| *is_warning));
        assert!(lines[0].1.contains(NO_PRIVILEGE_REASON) && lines[0].1.contains(OWN_USER_REMEDY));
        assert!(lines[1].1.contains(NO_SECCOMP_REASON) && lines[1].1.contains(NO_NETWORK_REMEDY));

        // No user of its own, but no network: the network line is the good news.
        let no_network = SandboxDecision {
            network: StepNetwork::None,
            ..neither
        };
        assert!(!no_network.log_lines()[1].0);

        // Descriptors the Runner inherited keep every step from running: said first (#15699).
        let inherited = SandboxDecision {
            inherited_descriptors: vec![142, 145],
            ..both
        };
        assert_eq!(
            inherited.report(),
            json!({ "user": "own-user", "network": "none", "inheritedDescriptors": [142, 145] })
        );
        let lines = inherited.log_lines();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].0);
        assert_eq!(
            lines[0].1,
            format!("JavaScript steps cannot run: this Runner's process holds file descriptors it inherited without close-on-exec (142, 145), and a JavaScript step's process runs beside its standard streams alone. {INHERITED_DESCRIPTORS_REMEDY}")
        );
    }

    #[test]
    fn a_descriptor_is_inherited_when_its_flags_hold_no_close_on_exec() {
        assert_eq!(
            is_close_on_exec("pos:\t0\nflags:\t02000002\nmnt_id:\t21\n"),
            Some(true)
        );
        assert_eq!(
            is_close_on_exec("pos:\t0\nflags:\t0100002\nmnt_id:\t21\n"),
            Some(false)
        );
        assert_eq!(is_close_on_exec("pos:\t0\n"), None);
    }

    #[test]
    fn each_running_step_holds_a_user_no_other_holds_and_one_left_running_is_kept_from_the_rest() {
        let pool = SandboxIdentityPool::new(61_000..=61_002);
        assert_eq!(pool.acquire(), Ok(61_000));
        assert_eq!(pool.acquire(), Ok(61_001));
        assert_eq!(pool.acquire(), Ok(61_002));
        assert_eq!(pool.acquire(), Err(ALL_SANDBOX_USERS_IN_USE_MESSAGE));
        assert_eq!(pool.active_count(), 3);

        // 61_001's step left a process behind: no step runs as it again.
        pool.finish(61_001, true);
        pool.finish(61_000, false);
        assert!(pool.is_quarantined(61_001));
        assert_eq!(pool.acquire(), Ok(61_000));
        assert_eq!(pool.acquire(), Err(ALL_SANDBOX_USERS_IN_USE_MESSAGE));
        pool.finish(61_002, false);
        assert_eq!(pool.acquire(), Ok(61_002));
        assert_eq!(pool.active_count(), 2);
    }
}
