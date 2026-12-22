//! The global Runner's JavaScript sandbox launcher (`javascript-sandbox`, Node's
//! `Native/javascript-sandbox.c`): starts one JavaScript step's process as a user of its own,
//! nothing of the Runner's own.
//!
//! The Runner's image installs it setuid root, owned `root:nonroot` with mode 4750, so the
//! Runner's group alone may run it (`rust/Dockerfile.runner`). It needs root for one thing: to
//! switch the step's process to the step's user. Everything else it does as the user that ran
//! it, or as the step's user.
//!
//! ```text
//! javascript-sandbox check
//! ```
//! Exits 0 when it can switch a process to a sandbox user, 71 when the container does not let
//! it (no-new-privileges, `allowPrivilegeEscalation: false`, `SETUID` or `SETGID` dropped, or
//! the file lost its setuid bit), 70 when its step side is not beside it.
//!
//! ```text
//! javascript-sandbox run <uid> <program> [arguments...]
//! ```
//! Runs `<program>` as `<uid>` (and the group of the same number) through its step side
//! ([`crate::step`]), which it starts beside its own file as that user, with no supplementary
//! group and none of this process's privileges, in `/`, with an environment of only the names
//! [`ALLOWED_ENVIRONMENT`] lists, and its standard streams only. The step side holds the step's
//! process to a session of its own, the parent-death signal, no new privileges, no core dump
//! and no byte written to a file, then stops itself; this process then gives up root and holds
//! the step's user, with the user that ran it as its real user, so that user may
//! end it, and its end ends the step's process; it ends when that user's process does; and it
//! lets the step go on. So the Runner ends a step by ending this process, which it may signal.
//! Exits with the step's exit code, or 128 and the signal that ended it.
//!
//! ```text
//! javascript-sandbox reap <uid>
//! ```
//! Kills every process `<uid>` still has in this PID namespace, as `<uid>`: what an ended step
//! left behind, before the Runner gives `<uid>` to another step.
//!
//! `<uid>` must lie within [`crate::identity::SANDBOX_IDENTITY_MIN`] and
//! [`crate::identity::SANDBOX_IDENTITY_MAX`]. A caller whose own user or group lies there is
//! refused: a step's process must never start another.
//!
//! Exit codes ([`crate::exit`]): 64 usage, 65 a user outside the range, 66 a refused caller,
//! 70 an internal failure, 71 no privilege to switch users.
//!
//! Node's launcher forked and set the step's process up before it ran the step's program. Rust
//! forks only to run a program, so the step's process is the step side, a program of its own,
//! and the two hand the step over with a stop and a continue, where Node's handed it over with
//! a byte on a pipe.

use std::ffi::OsString;

/// The only names the step's process is given, taken from this process's own environment,
/// which the Runner builds for it (`ALLOWED_ENVIRONMENT`): nothing that tells a program to load
/// code, and none of the Runner's settings or keys.
pub const ALLOWED_ENVIRONMENT: [&str; 9] = [
    "PATH",
    "NODE_PATH",
    "NODE_ENV",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "TZ",
    "LANG",
    "LC_ALL",
];

/// At most this many names, as Node's launcher's environment held at most 15 and its end.
pub const MAX_ENVIRONMENT_ENTRIES: usize = 15;

/// How many times `reap` kills what a user has: a process forked during one round dies in the
/// next (`REAP_ROUNDS`).
pub const REAP_ROUNDS: usize = 3;

/// The names [`ALLOWED_ENVIRONMENT`] lists, with their values, from `environment`, in its order,
/// at most [`MAX_ENVIRONMENT_ENTRIES`] of them (`build_environment`).
pub fn allowed_environment(
    environment: impl IntoIterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    environment
        .into_iter()
        .filter(|(name, _)| {
            name.to_str()
                .is_some_and(|name| ALLOWED_ENVIRONMENT.contains(&name))
        })
        .take(MAX_ENVIRONMENT_ENTRIES)
        .collect()
}

/// Runs the launcher with `args` (its own name first) and returns its exit code.
pub fn main(args: Vec<OsString>) -> u8 {
    #[cfg(target_os = "linux")]
    {
        linux::main(args)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = args;
        crate::exit::INTERNAL
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn detach_streams_for_test() {
    linux::detach_streams();
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{allowed_environment, REAP_ROUNDS};
    use crate::exit;
    use crate::identity::{
        is_sandbox_identity, parse_identity, switch_identity, ProcessStatus, SANDBOX_IDENTITY_MIN,
    };
    use rustix::io::Errno;
    use rustix::process::{
        getgid, getppid, getrlimit, getuid, kill_process, kill_process_group,
        set_parent_process_death_signal, umask, waitpid, Gid, Pid, Resource, Signal, Uid,
        WaitOptions, WaitStatus,
    };
    use rustix::thread::{
        set_no_new_privs, set_thread_groups, set_thread_res_gid, set_thread_res_uid,
    };
    use std::ffi::{OsStr, OsString};
    use std::fs::OpenOptions;
    use std::os::unix::process::CommandExt as _;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::Duration;

    pub(super) enum SpawnFailure {
        NoPrivilege,
        Internal,
    }

    pub(super) trait LauncherOps {
        fn caller_uid(&self) -> Uid;
        fn caller_gid(&self) -> Gid;
        fn ppid(&self) -> Option<Pid>;
        fn step_side(&self) -> Option<PathBuf>;
        fn switch_identity(&self, identity: u32) -> bool;
        fn reap_kill_all(&self);
        fn reap_sleep(&self);
        fn set_no_new_privs(&self) -> bool;
        fn set_umask_077(&self);
        fn spawn_step(
            &self,
            step_side: &Path,
            identity: u32,
            program: &OsStr,
            args: &[OsString],
        ) -> Result<Pid, SpawnFailure>;
        fn wait_step(&self, step: Pid, options: WaitOptions) -> Waited;
        fn hold_step(&self, caller_uid: Uid, caller_gid: Gid, identity: u32) -> bool;
        fn set_pdeathsig_kill(&self) -> bool;
        fn signal_step(&self, step: Pid, signal: Signal) -> bool;
        fn detach_streams(&self);
    }

    pub(super) struct RealLauncherOps;

    impl LauncherOps for RealLauncherOps {
        fn caller_uid(&self) -> Uid {
            getuid()
        }

        fn caller_gid(&self) -> Gid {
            getgid()
        }

        fn ppid(&self) -> Option<Pid> {
            getppid()
        }

        fn step_side(&self) -> Option<PathBuf> {
            step_side()
        }

        fn switch_identity(&self, identity: u32) -> bool {
            switch_identity(identity)
        }

        fn reap_kill_all(&self) {
            let _ = kill_process_group(Pid::INIT, Signal::KILL);
        }

        fn reap_sleep(&self) {
            std::thread::sleep(Duration::from_millis(5));
        }

        fn set_no_new_privs(&self) -> bool {
            set_no_new_privs(true).is_ok()
        }

        fn set_umask_077(&self) {
            umask(rustix::fs::Mode::from_raw_mode(0o077));
        }

        fn spawn_step(
            &self,
            step_side: &Path,
            identity: u32,
            program: &OsStr,
            args: &[OsString],
        ) -> Result<Pid, SpawnFailure> {
            spawn_step_with(
                step_side,
                identity,
                program,
                args,
                clear_supplementary_groups,
            )
        }

        fn wait_step(&self, step: Pid, options: WaitOptions) -> Waited {
            wait(step, options)
        }

        fn hold_step(&self, caller_uid: Uid, caller_gid: Gid, identity: u32) -> bool {
            hold_step(caller_uid, caller_gid, identity)
        }

        fn set_pdeathsig_kill(&self) -> bool {
            set_parent_process_death_signal(Some(Signal::KILL)).is_ok()
        }

        fn signal_step(&self, step: Pid, signal: Signal) -> bool {
            kill_process(step, signal).is_ok()
        }

        fn detach_streams(&self) {
            detach_streams();
        }
    }

    /// Clears all supplementary groups on this thread (`setgroups(0, NULL)`) and confirms
    /// `/proc/self/status` reports an empty `Groups:` list.
    ///
    /// `std::os::unix::process::CommandExt::uid` and `.gid` only invoke `setuid`/`setgid` and
    /// never `setgroups(0, NULL)`, while `CommandExt::groups` remains unstable
    /// (`rust-lang/rust#90747`). Clearing supplementary groups on the launcher's main thread
    /// immediately before `Command::spawn` ensures the forked child inherits an empty group
    /// list while staying on the same thread (required so Linux's thread-scoped
    /// `PR_SET_PDEATHSIG` does not fire prematurely).
    pub(super) fn clear_supplementary_groups() -> rustix::io::Result<()> {
        set_thread_groups(&[])?;
        if ProcessStatus::of("self").is_some_and(|status| status.groups.is_empty()) {
            Ok(())
        } else {
            Err(Errno::PERM)
        }
    }

    pub(super) fn spawn_step_with(
        step_side: &Path,
        identity: u32,
        program: &OsStr,
        args: &[OsString],
        clear_groups: impl FnOnce() -> rustix::io::Result<()>,
    ) -> Result<Pid, SpawnFailure> {
        if let Err(error) = clear_groups() {
            return Err(if error == Errno::PERM {
                SpawnFailure::NoPrivilege
            } else {
                SpawnFailure::Internal
            });
        }
        let started = Command::new(step_side)
            .arg(program)
            .args(args)
            .env_clear()
            .envs(allowed_environment(std::env::vars_os()))
            .current_dir("/")
            .uid(identity)
            .gid(identity)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn();
        match started {
            Ok(child) => Ok(Pid::from_child(&child)),
            Err(error) if Errno::from_io_error(&error) == Some(Errno::PERM) => {
                Err(SpawnFailure::NoPrivilege)
            }
            Err(_) => Err(SpawnFailure::Internal),
        }
    }

    pub(super) fn main(args: Vec<OsString>) -> u8 {
        main_with(args, &RealLauncherOps)
    }

    pub(super) fn main_with(args: Vec<OsString>, ops: &dyn LauncherOps) -> u8 {
        if is_sandbox_identity(ops.caller_uid().as_raw())
            || is_sandbox_identity(ops.caller_gid().as_raw())
        {
            return exit::REFUSED_CALLER;
        }
        let words: Vec<Option<&str>> = args.iter().skip(1).map(|arg| arg.to_str()).collect();
        match words.as_slice() {
            [Some("check")] => check_with(ops),
            [Some("reap"), identity] => match identity.and_then(parse_identity) {
                Some(identity) => reap_with(identity, ops),
                None => exit::IDENTITY_OUT_OF_RANGE,
            },
            [Some("run"), identity, _, ..] => match identity.and_then(parse_identity) {
                Some(identity) => run_with(identity, &args[3], &args[4..], ops),
                None => exit::IDENTITY_OUT_OF_RANGE,
            },
            _ => exit::USAGE,
        }
    }

    /// The step side, beside this program's own file (`/usr/lib/oneuptime-runner` in the image),
    /// when it is there.
    pub(super) fn step_side() -> Option<PathBuf> {
        step_side_beside(&std::env::current_exe().ok()?)
    }

    pub(super) fn step_side_beside(executable: &Path) -> Option<PathBuf> {
        let path = executable.with_file_name(crate::STEP_SIDE_NAME);
        std::fs::metadata(&path)
            .ok()
            .filter(std::fs::Metadata::is_file)
            .map(|_| path)
    }

    /// Whether a step can be started here: the step side is installed, and this process can
    /// switch to a step's user. It does, and ends.
    fn check_with(ops: &dyn LauncherOps) -> u8 {
        if ops.step_side().is_none() {
            return exit::INTERNAL;
        }
        if ops.switch_identity(SANDBOX_IDENTITY_MIN) {
            0
        } else {
            exit::NO_PRIVILEGE
        }
    }

    /// As the step's user, every process that user has here, and only those: `kill(-1)` reaches
    /// the processes the caller may signal, and never the caller itself. It answers success
    /// whenever any other process exists, signalled or not, so it says nothing of what is left:
    /// a few rounds catch a process forked during the one before, and the Runner then reads
    /// `/proc` for anything still alive.
    fn reap_with(identity: u32, ops: &dyn LauncherOps) -> u8 {
        if !ops.switch_identity(identity) {
            return exit::NO_PRIVILEGE;
        }
        for _ in 0..REAP_ROUNDS {
            ops.reap_kill_all();
            ops.reap_sleep();
        }
        0
    }

    fn run_with(identity: u32, program: &OsStr, args: &[OsString], ops: &dyn LauncherOps) -> u8 {
        let caller_uid = ops.caller_uid();
        let caller_gid = ops.caller_gid();
        let Some(runner) = ops.ppid() else {
            return exit::INTERNAL;
        };
        if !Path::new(program).is_absolute() {
            return exit::USAGE;
        }
        let Some(step_side) = ops.step_side() else {
            return exit::INTERNAL;
        };

        // What the step's process inherits: no privilege it could gain by running a program,
        // however that program is installed, and files only its own user may read.
        if !ops.set_no_new_privs() {
            return exit::INTERNAL;
        }
        ops.set_umask_077();

        // As the step's user, with no supplementary group: the switch happens in the step's
        // process before it runs the step side, and fails there without the privilege to make it.
        let step = match ops.spawn_step(&step_side, identity, program, args) {
            Ok(step) => step,
            Err(SpawnFailure::NoPrivilege) => return exit::NO_PRIVILEGE,
            Err(SpawnFailure::Internal) => return exit::INTERNAL,
        };

        // The step side stops itself once this process's end would end it, and before it runs
        // anything of the step's.
        match ops.wait_step(step, WaitOptions::UNTRACED) {
            Waited::Stopped => {}
            Waited::Ended(code) => return code,
        }

        // This process gives up root and holds the step's user, so the user that ran it may end
        // it, and its end ends the step's process (the kernel sends the parent-death signal with
        // the dying parent's own credentials); and it ends when that user's process ends. Then it
        // lets the step go on.
        if !ops.hold_step(caller_uid, caller_gid, identity) {
            let _ = ops.signal_step(step, Signal::KILL);
            let _ = ops.wait_step(step, WaitOptions::empty());
            return exit::INTERNAL;
        }
        if !ops.set_pdeathsig_kill() || ops.ppid() != Some(runner) {
            return exit::INTERNAL;
        }
        if !ops.signal_step(step, Signal::CONT) {
            return exit::INTERNAL;
        }

        // Its copies of the step's streams are closed, so the Runner reads the end of the step's
        // output when the step's process closes it.
        ops.detach_streams();

        match ops.wait_step(step, WaitOptions::empty()) {
            Waited::Ended(code) => code,
            Waited::Stopped => exit::INTERNAL,
        }
    }

    /// This process, while the step runs (`hold_step`): the caller's group, the caller's user as
    /// its real user and the step's user as its effective and saved one, and no capability (a
    /// change of user away from root clears them all). With the caller's real user the caller
    /// may signal it; with the step's effective user its death may signal the step.
    pub(super) fn hold_step(caller_uid: Uid, caller_gid: Gid, identity: u32) -> bool {
        let step = Uid::from_raw(identity);
        set_thread_res_gid(caller_gid, caller_gid, caller_gid).is_ok()
            && set_thread_res_uid(caller_uid, step, step).is_ok()
            && ProcessStatus::of("self").is_some_and(|status| {
                status.uids.first() == Some(&caller_uid.as_raw())
                    && status.uids.get(1) == Some(&identity)
                    && status.uids.get(2) == Some(&identity)
            })
    }

    /// Every standard stream on `/dev/null`, and nothing else open.
    pub(super) fn detach_streams() {
        if let Ok(null) = OpenOptions::new().read(true).write(true).open("/dev/null") {
            let _ = rustix::stdio::dup2_stdin(&null);
            let _ = rustix::stdio::dup2_stdout(&null);
            let _ = rustix::stdio::dup2_stderr(&null);
        }
        close_fds_from(3);
    }

    /// Closes every open file descriptor `>= first`, matching Node's `close_fds_from`.
    ///
    /// Reads `/proc/self/fd` into a `Vec` first so the directory stream closes before any
    /// descriptor is closed, and skips the directory's own descriptor. Falls back to scanning
    /// up to `RLIMIT_NOFILE` (capped at 65,536) if `/proc/self/fd` is unavailable.
    fn close_fds_from(first: i32) {
        for fd in fds_to_close_from(Path::new("/proc/self/fd"), std::process::id(), first) {
            let _ = nix::unistd::close(fd);
        }
    }

    pub(super) fn fds_to_close_from(fd_dir: &Path, pid: u32, first: i32) -> Vec<i32> {
        let listing = format!("/proc/{pid}/fd");
        match std::fs::read_dir(fd_dir) {
            Ok(entries) => entries
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    let fd = entry.file_name().to_str()?.parse::<i32>().ok()?;
                    if fd < first {
                        return None;
                    }
                    if std::fs::read_link(entry.path())
                        .is_ok_and(|target| target == Path::new(&listing))
                    {
                        return None;
                    }
                    Some(fd)
                })
                .collect(),
            Err(_) => {
                let limit = getrlimit(Resource::Nofile)
                    .current
                    .and_then(|v| i32::try_from(v.min(65_536)).ok())
                    .unwrap_or(65_536);
                (first..limit).collect()
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum Waited {
        Stopped,
        Ended(u8),
    }

    /// Waits for `step` to stop (with [`WaitOptions::UNTRACED`]) or end, and says which: an
    /// end with its exit code, or 128 and the signal that ended it.
    pub(super) fn wait(step: Pid, options: WaitOptions) -> Waited {
        loop {
            match waitpid(Some(step), options) {
                Ok(Some((_, status))) => {
                    if let Some(code) = ended(status) {
                        return Waited::Ended(code);
                    }
                    if status.stopped() {
                        return Waited::Stopped;
                    }
                }
                Ok(None) | Err(Errno::INTR) => {}
                Err(_) => return Waited::Ended(exit::INTERNAL),
            }
        }
    }

    fn ended(status: WaitStatus) -> Option<u8> {
        if !status.exited() && !status.signaled() {
            return None;
        }
        Some(
            crate::exit_code_of(status.exit_status(), status.terminating_signal())
                .unwrap_or(exit::INTERNAL),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use crate::exit;
    #[cfg(target_os = "linux")]
    use linux::LauncherOps as _;
    #[cfg(target_os = "linux")]
    use rustix::process::{getgid, getuid, kill_process, Gid, Pid, Signal, Uid, WaitOptions};
    #[cfg(target_os = "linux")]
    use std::cell::RefCell;
    #[cfg(target_os = "linux")]
    use std::collections::VecDeque;
    #[cfg(target_os = "linux")]
    use std::ffi::OsStr;
    #[cfg(target_os = "linux")]
    use std::os::fd::AsRawFd as _;
    #[cfg(target_os = "linux")]
    use std::os::unix::fs::PermissionsExt as _;
    #[cfg(target_os = "linux")]
    use std::path::{Path, PathBuf};
    #[cfg(target_os = "linux")]
    use std::process::Command;

    #[test]
    fn the_steps_environment_holds_only_the_names_node_passed() {
        let given = [
            ("ONEUPTIME_RUNNER_KEY", "the-runners-key"),
            ("PATH", "/usr/bin"),
            ("NODE_OPTIONS", "--require /tmp/evil.js"),
            ("LD_PRELOAD", "/tmp/evil.so"),
            ("TZ", "Europe/Berlin"),
            ("LANG", "C.UTF-8"),
        ]
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
        let kept: Vec<(String, String)> = allowed_environment(given)
            .into_iter()
            .map(|(name, value)| {
                (
                    name.to_string_lossy().into_owned(),
                    value.to_string_lossy().into_owned(),
                )
            })
            .collect();
        assert_eq!(
            kept,
            [
                ("PATH", "/usr/bin"),
                ("TZ", "Europe/Berlin"),
                ("LANG", "C.UTF-8")
            ]
            .map(|(name, value)| (name.to_string(), value.to_string()))
        );

        let many = (0..40).map(|_| (OsString::from("PATH"), OsString::from("/bin")));
        assert_eq!(allowed_environment(many).len(), MAX_ENVIRONMENT_ENTRIES);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn launcher_dispatch_check_reap_and_run_cover_every_security_branch() {
        struct FakeLauncher {
            uid: Uid,
            gid: Gid,
            ppids: RefCell<VecDeque<Option<Pid>>>,
            step_side: Option<PathBuf>,
            switch_ok: bool,
            no_new_privs_ok: bool,
            spawn_result: RefCell<Option<Result<Pid, linux::SpawnFailure>>>,
            waits: RefCell<VecDeque<linux::Waited>>,
            hold_ok: bool,
            pdeathsig_ok: bool,
            signal_ok: bool,
            reap_kills: RefCell<usize>,
            signals: RefCell<Vec<Signal>>,
            detached: RefCell<bool>,
        }

        impl FakeLauncher {
            fn healthy() -> Self {
                let runner = Pid::from_raw(9001);
                let step = Pid::from_raw(9002).unwrap_or(Pid::INIT);
                Self {
                    uid: Uid::from_raw(1000),
                    gid: Gid::from_raw(1000),
                    ppids: RefCell::new(VecDeque::from([runner, runner])),
                    step_side: Some(PathBuf::from(
                        "/usr/lib/oneuptime-runner/javascript-sandbox-step",
                    )),
                    switch_ok: true,
                    no_new_privs_ok: true,
                    spawn_result: RefCell::new(Some(Ok(step))),
                    waits: RefCell::new(VecDeque::from([
                        linux::Waited::Stopped,
                        linux::Waited::Ended(0),
                    ])),
                    hold_ok: true,
                    pdeathsig_ok: true,
                    signal_ok: true,
                    reap_kills: RefCell::new(0),
                    signals: RefCell::new(Vec::new()),
                    detached: RefCell::new(false),
                }
            }
        }

        impl linux::LauncherOps for FakeLauncher {
            fn caller_uid(&self) -> Uid {
                self.uid
            }

            fn caller_gid(&self) -> Gid {
                self.gid
            }

            fn ppid(&self) -> Option<Pid> {
                self.ppids.borrow_mut().pop_front().flatten()
            }

            fn step_side(&self) -> Option<PathBuf> {
                self.step_side.clone()
            }

            fn switch_identity(&self, _identity: u32) -> bool {
                self.switch_ok
            }

            fn reap_kill_all(&self) {
                *self.reap_kills.borrow_mut() += 1;
            }

            fn reap_sleep(&self) {}

            fn set_no_new_privs(&self) -> bool {
                self.no_new_privs_ok
            }

            fn set_umask_077(&self) {}

            fn spawn_step(
                &self,
                _step_side: &Path,
                _identity: u32,
                _program: &OsStr,
                _args: &[OsString],
            ) -> Result<Pid, linux::SpawnFailure> {
                self.spawn_result
                    .borrow_mut()
                    .take()
                    .unwrap_or(Err(linux::SpawnFailure::Internal))
            }

            fn wait_step(&self, _step: Pid, _options: WaitOptions) -> linux::Waited {
                self.waits
                    .borrow_mut()
                    .pop_front()
                    .unwrap_or(linux::Waited::Ended(exit::INTERNAL))
            }

            fn hold_step(&self, _caller_uid: Uid, _caller_gid: Gid, _identity: u32) -> bool {
                self.hold_ok
            }

            fn set_pdeathsig_kill(&self) -> bool {
                self.pdeathsig_ok
            }

            fn signal_step(&self, _step: Pid, signal: Signal) -> bool {
                self.signals.borrow_mut().push(signal);
                self.signal_ok
            }

            fn detach_streams(&self) {
                *self.detached.borrow_mut() = true;
            }
        }

        let argv = |parts: &[&str]| parts.iter().map(OsString::from).collect::<Vec<_>>();

        // Refused callers (sandbox uid or gid).
        let mut ops = FakeLauncher::healthy();
        ops.uid = Uid::from_raw(61_000);
        assert_eq!(
            linux::main_with(argv(&["l", "check"]), &ops),
            exit::REFUSED_CALLER
        );
        let mut ops = FakeLauncher::healthy();
        ops.gid = Gid::from_raw(61_001);
        assert_eq!(
            linux::main_with(argv(&["l", "check"]), &ops),
            exit::REFUSED_CALLER
        );

        // Usage & identity range errors.
        assert_eq!(
            linux::main_with(argv(&["l"]), &FakeLauncher::healthy()),
            exit::USAGE
        );
        assert_eq!(
            linux::main_with(argv(&["l", "unknown"]), &FakeLauncher::healthy()),
            exit::USAGE
        );
        assert_eq!(
            linux::main_with(argv(&["l", "reap", "1000"]), &FakeLauncher::healthy()),
            exit::IDENTITY_OUT_OF_RANGE
        );
        assert_eq!(
            linux::main_with(
                argv(&["l", "run", "99999", "/bin/true"]),
                &FakeLauncher::healthy()
            ),
            exit::IDENTITY_OUT_OF_RANGE
        );

        // check branches.
        assert_eq!(
            linux::main_with(argv(&["l", "check"]), &FakeLauncher::healthy()),
            0
        );
        let mut ops = FakeLauncher::healthy();
        ops.step_side = None;
        assert_eq!(
            linux::main_with(argv(&["l", "check"]), &ops),
            exit::INTERNAL
        );
        let mut ops = FakeLauncher::healthy();
        ops.switch_ok = false;
        assert_eq!(
            linux::main_with(argv(&["l", "check"]), &ops),
            exit::NO_PRIVILEGE
        );

        // reap branches.
        let ops = FakeLauncher::healthy();
        assert_eq!(linux::main_with(argv(&["l", "reap", "61000"]), &ops), 0);
        assert_eq!(*ops.reap_kills.borrow(), REAP_ROUNDS);
        let mut ops = FakeLauncher::healthy();
        ops.switch_ok = false;
        assert_eq!(
            linux::main_with(argv(&["l", "reap", "61000"]), &ops),
            exit::NO_PRIVILEGE
        );

        // run happy path.
        let ops = FakeLauncher::healthy();
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true", "arg1"]), &ops),
            0
        );
        assert_eq!(*ops.signals.borrow(), vec![Signal::CONT]);
        assert!(*ops.detached.borrow());

        // run failure & race branches.
        let ops = FakeLauncher::healthy();
        *ops.ppids.borrow_mut() = VecDeque::from([None]);
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true"]), &ops),
            exit::INTERNAL
        );
        assert_eq!(
            linux::main_with(
                argv(&["l", "run", "61000", "relative"]),
                &FakeLauncher::healthy()
            ),
            exit::USAGE
        );
        let mut ops = FakeLauncher::healthy();
        ops.step_side = None;
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true"]), &ops),
            exit::INTERNAL
        );
        let mut ops = FakeLauncher::healthy();
        ops.no_new_privs_ok = false;
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true"]), &ops),
            exit::INTERNAL
        );
        let ops = FakeLauncher::healthy();
        *ops.spawn_result.borrow_mut() = Some(Err(linux::SpawnFailure::NoPrivilege));
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true"]), &ops),
            exit::NO_PRIVILEGE
        );
        let ops = FakeLauncher::healthy();
        *ops.spawn_result.borrow_mut() = Some(Err(linux::SpawnFailure::Internal));
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true"]), &ops),
            exit::INTERNAL
        );

        // Child exited before stopping -> propagates child exit code.
        let ops = FakeLauncher::healthy();
        *ops.waits.borrow_mut() = VecDeque::from([linux::Waited::Ended(71)]);
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true"]), &ops),
            71
        );

        // hold_step failure kills and reaps stopped child.
        let mut ops = FakeLauncher::healthy();
        ops.hold_ok = false;
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true"]), &ops),
            exit::INTERNAL
        );
        assert_eq!(*ops.signals.borrow(), vec![Signal::KILL]);

        // pdeathsig failure & runner-died race.
        let mut ops = FakeLauncher::healthy();
        ops.pdeathsig_ok = false;
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true"]), &ops),
            exit::INTERNAL
        );
        let ops = FakeLauncher::healthy();
        *ops.ppids.borrow_mut() = VecDeque::from([Pid::from_raw(9001), Pid::from_raw(1)]);
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true"]), &ops),
            exit::INTERNAL
        );

        // SIGCONT failure.
        let mut ops = FakeLauncher::healthy();
        ops.signal_ok = false;
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true"]), &ops),
            exit::INTERNAL
        );

        // Second wait unexpectedly reports Stopped -> INTERNAL.
        let ops = FakeLauncher::healthy();
        *ops.waits.borrow_mut() = VecDeque::from([linux::Waited::Stopped, linux::Waited::Stopped]);
        assert_eq!(
            linux::main_with(argv(&["l", "run", "61000", "/bin/true"]), &ops),
            exit::INTERNAL
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_launcher_entrypoints_wait_and_fd_fallback_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let argv = |parts: &[&str]| parts.iter().map(OsString::from).collect::<Vec<_>>();

        // Real unprivileged main entrypoints (usage, out of range, missing step side, reap).
        assert_eq!(main(argv(&["launcher"])), exit::USAGE);
        assert_eq!(main(argv(&["launcher", "check"])), exit::INTERNAL);
        assert_eq!(
            main(argv(&["launcher", "reap", "61000"])),
            exit::NO_PRIVILEGE
        );
        assert_eq!(
            main(argv(&["launcher", "run", "61000", "relative"])),
            exit::USAGE
        );
        assert_eq!(
            main(argv(&["launcher", "run", "61000", "/bin/true"])),
            exit::INTERNAL
        );
        assert!(!linux::hold_step(getuid(), getgid(), 61_000));

        // step_side_beside finds a sibling file and ignores missing siblings.
        let tmp = std::env::temp_dir().join(format!("ou-launcher-side-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        let fake_exe = tmp.join("javascript-sandbox");
        let fake_step = tmp.join(crate::STEP_SIDE_NAME);
        std::fs::write(&fake_exe, b"")?;
        assert_eq!(linux::step_side_beside(&fake_exe), None);
        std::fs::write(&fake_step, b"")?;
        assert_eq!(linux::step_side_beside(&fake_exe), Some(fake_step.clone()));
        let _ = std::fs::remove_dir_all(&tmp);

        // Fallback fd scan when /proc/self/fd cannot be read returns a bounded range.
        let fallback = linux::fds_to_close_from(Path::new("/nonexistent-proc-fd"), 1, 3);
        assert_eq!(fallback.first(), Some(&3));
        assert!(fallback.len() <= 65_536);

        // Real wait(): exit code, SIGSTOP -> SIGCONT -> exit, SIGKILL -> 128 + 9, and ECHILD.
        let child_exit = Command::new("/bin/sh").args(["-c", "exit 42"]).spawn()?;
        let pid_exit = Pid::from_child(&child_exit);
        assert_eq!(
            linux::wait(pid_exit, WaitOptions::empty()),
            linux::Waited::Ended(42)
        );
        // Waiting again on an already-reaped child returns ECHILD -> INTERNAL.
        assert_eq!(
            linux::wait(pid_exit, WaitOptions::empty()),
            linux::Waited::Ended(exit::INTERNAL)
        );

        let child_stop = Command::new("/bin/sh")
            .args(["-c", "kill -STOP $$; exit 7"])
            .spawn()?;
        let pid_stop = Pid::from_child(&child_stop);
        assert_eq!(
            linux::wait(pid_stop, WaitOptions::UNTRACED),
            linux::Waited::Stopped
        );
        kill_process(pid_stop, Signal::CONT)?;
        assert_eq!(
            linux::wait(pid_stop, WaitOptions::empty()),
            linux::Waited::Ended(7)
        );

        let child_kill = Command::new("/bin/sleep").arg("30").spawn()?;
        let pid_kill = Pid::from_child(&child_kill);
        assert!(linux::LauncherOps::signal_step(
            &linux::RealLauncherOps,
            pid_kill,
            Signal::KILL
        ));
        assert_eq!(
            linux::LauncherOps::wait_step(&linux::RealLauncherOps, pid_kill, WaitOptions::empty()),
            linux::Waited::Ended(137)
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_launcher_ops_hardening_and_spawn_paths_in_subprocess(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const CHILD_ENV: &str = "OU_JS_SANDBOX_LAUNCHER_OPS_CHILD";

        if std::env::var(CHILD_ENV).is_ok() {
            let real = linux::RealLauncherOps;
            real.reap_sleep();
            assert!(real.set_no_new_privs());
            assert!(real.set_pdeathsig_kill());
            real.set_umask_077();
            assert!(!real.hold_step(real.caller_uid(), real.caller_gid(), 61_000));
            let caller_uid = real.caller_uid().as_raw();
            // Unprivileged `real.spawn_step` must fail on `setgroups(0, NULL)` with NoPrivilege
            // (even when `identity == caller_uid`) before spawning any child process.
            assert!(matches!(
                real.spawn_step(Path::new("/bin/true"), 61_000, OsStr::new("/bin/true"), &[]),
                Err(linux::SpawnFailure::NoPrivilege)
            ));
            assert!(matches!(
                real.spawn_step(
                    Path::new("/bin/true"),
                    caller_uid,
                    OsStr::new("/bin/true"),
                    &[]
                ),
                Err(linux::SpawnFailure::NoPrivilege)
            ));
            // `clear_groups` errors short-circuit before spawning any child.
            let sentinel = std::env::temp_dir().join(format!(
                "ou-launcher-no-spawn-sentinel-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&sentinel);
            assert!(matches!(
                linux::spawn_step_with(
                    Path::new("/bin/sh"),
                    caller_uid,
                    OsStr::new("-c"),
                    &[OsString::from(format!("touch {}", sentinel.display()))],
                    || Err(rustix::io::Errno::PERM),
                ),
                Err(linux::SpawnFailure::NoPrivilege)
            ));
            assert!(
                !sentinel.exists(),
                "child must not spawn when setgroups(0, NULL) fails with EPERM"
            );
            assert!(matches!(
                linux::spawn_step_with(
                    Path::new("/bin/sh"),
                    caller_uid,
                    OsStr::new("-c"),
                    &[OsString::from(format!("touch {}", sentinel.display()))],
                    || Err(rustix::io::Errno::INVAL),
                ),
                Err(linux::SpawnFailure::Internal)
            ));
            assert!(
                !sentinel.exists(),
                "child must not spawn when setgroups(0, NULL) fails with unexpected error"
            );
            // Once `clear_groups` succeeds, `Command::spawn` enforces uid/gid privilege and
            // executable resolution.
            assert!(matches!(
                linux::spawn_step_with(
                    Path::new("/bin/true"),
                    61_000,
                    OsStr::new("/bin/true"),
                    &[],
                    || Ok(()),
                ),
                Err(linux::SpawnFailure::NoPrivilege)
            ));
            assert!(matches!(
                linux::spawn_step_with(
                    Path::new("/nonexistent-oneuptime-step"),
                    caller_uid,
                    OsStr::new("/bin/true"),
                    &[],
                    || Ok(()),
                ),
                Err(linux::SpawnFailure::Internal)
            ));
            if let Ok(pid) = linux::spawn_step_with(
                Path::new("/bin/true"),
                caller_uid,
                OsStr::new("/bin/true"),
                &[],
                || Ok(()),
            ) {
                let _ = real.wait_step(pid, WaitOptions::empty());
            }
            real.detach_streams();
            return Ok(());
        }

        let status = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "launcher::tests::real_launcher_ops_hardening_and_spawn_paths_in_subprocess",
                "--test-threads=1",
            ])
            .env(CHILD_ENV, "1")
            .status()?;
        assert!(status.success(), "launcher ops child failed: {status}");
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn detach_streams_closes_inherited_non_cloexec_fds() -> Result<(), Box<dyn std::error::Error>> {
        const CHILD_ENV: &str = "OU_JS_SANDBOX_TEST_LEAKED_FD";

        if let Ok(raw) = std::env::var(CHILD_ENV) {
            let leaked_fd: i32 = raw.parse()?;
            let leaked_path = format!("/proc/self/fd/{leaked_fd}");
            if !Path::new(&leaked_path).exists() {
                std::process::exit(11);
            }

            linux::detach_streams();

            let listing = format!("/proc/{}/fd", std::process::id());
            let mut remaining = Vec::new();
            for entry in std::fs::read_dir("/proc/self/fd")? {
                let entry = entry?;
                let Some(fd) = entry
                    .file_name()
                    .to_str()
                    .and_then(|s| s.parse::<i32>().ok())
                else {
                    continue;
                };
                if std::fs::read_link(entry.path())
                    .is_ok_and(|target| target == Path::new(&listing))
                {
                    continue;
                }
                remaining.push(fd);
            }
            if remaining.contains(&leaked_fd) || remaining.iter().any(|&fd| fd > 2) {
                std::process::exit(12);
            }
            return Ok(());
        }

        // Parent test process: duplicate `/dev/null` WITHOUT `O_CLOEXEC` via safe
        // `rustix::io::dup`, spawn this exact test in a child process, and assert
        // `detach_streams()` closes the inherited descriptor (> 2).
        let file = std::fs::File::open("/dev/null")?;
        let inherited = rustix::io::dup(&file)?;
        let leaked_fd = inherited.as_raw_fd();
        assert!(leaked_fd > 2, "expected dup'd fd > 2, got {leaked_fd}");

        let status = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "launcher::tests::detach_streams_closes_inherited_non_cloexec_fds",
                "--test-threads=1",
            ])
            .env(CHILD_ENV, leaked_fd.to_string())
            .status()?;
        drop(inherited);
        assert!(
            status.success(),
            "child process failed to verify inherited FD closure: {status}"
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_process_launcher_to_step_handshake_verifies_clear_groups_and_isolation(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const CHILD_ENV: &str = "OU_JS_SANDBOX_E2E_HANDSHAKE_CHILD";

        if let Ok(out_path) = std::env::var(CHILD_ENV) {
            // Stand-in step-side script that follows the real `step.rs` protocol:
            // stops itself with SIGSTOP, waits for launcher SIGCONT, then writes its
            // cwd, filtered env, and NoNewPrivs to `out_path` and exits 19.
            let dir =
                std::env::temp_dir().join(format!("ou-launcher-e2e-step-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir)?;
            let step_script = dir.join(crate::STEP_SIDE_NAME);
            std::fs::write(
                &step_script,
                "#!/bin/sh\nkill -STOP $$\n{\n  echo \"cwd=$(pwd)\"\n  grep -E '^NoNewPrivs:' /proc/self/status\n  echo \"runner_key=${ONEUPTIME_RUNNER_KEY:-unset}\"\n  echo \"tz=${TZ:-unset}\"\n  echo \"prog=$1\"\n} > \"$2\"\nexit 19\n",
            )?;
            std::fs::set_permissions(&step_script, std::fs::Permissions::from_mode(0o755))?;

            struct RealProcessStepOps {
                step_side: PathBuf,
                clear_groups_called: RefCell<bool>,
            }

            impl linux::LauncherOps for RealProcessStepOps {
                fn caller_uid(&self) -> Uid {
                    getuid()
                }
                fn caller_gid(&self) -> Gid {
                    getgid()
                }
                fn ppid(&self) -> Option<Pid> {
                    linux::RealLauncherOps.ppid()
                }
                fn step_side(&self) -> Option<PathBuf> {
                    Some(self.step_side.clone())
                }
                fn switch_identity(&self, identity: u32) -> bool {
                    linux::RealLauncherOps.switch_identity(identity)
                }
                fn reap_kill_all(&self) {}
                fn reap_sleep(&self) {}
                fn set_no_new_privs(&self) -> bool {
                    linux::RealLauncherOps.set_no_new_privs()
                }
                fn set_umask_077(&self) {
                    linux::RealLauncherOps.set_umask_077();
                }
                fn spawn_step(
                    &self,
                    step_side: &Path,
                    _identity: u32,
                    program: &OsStr,
                    args: &[OsString],
                ) -> Result<Pid, linux::SpawnFailure> {
                    // Use the real `spawn_step_with` path with the caller's own uid/gid
                    // (since unprivileged unit tests lack CAP_SETUID/CAP_SETGID) while
                    // verifying `clear_groups` is invoked before `Command::spawn`.
                    linux::spawn_step_with(step_side, getuid().as_raw(), program, args, || {
                        *self.clear_groups_called.borrow_mut() = true;
                        Ok(())
                    })
                }
                fn wait_step(&self, step: Pid, options: WaitOptions) -> linux::Waited {
                    linux::RealLauncherOps.wait_step(step, options)
                }
                fn hold_step(&self, _caller_uid: Uid, _caller_gid: Gid, _identity: u32) -> bool {
                    true
                }
                fn set_pdeathsig_kill(&self) -> bool {
                    linux::RealLauncherOps.set_pdeathsig_kill()
                }
                fn signal_step(&self, step: Pid, signal: Signal) -> bool {
                    linux::RealLauncherOps.signal_step(step, signal)
                }
                fn detach_streams(&self) {
                    linux::RealLauncherOps.detach_streams();
                }
            }

            let ops = RealProcessStepOps {
                step_side: step_script,
                clear_groups_called: RefCell::new(false),
            };
            let code = linux::main_with(
                vec![
                    OsString::from("javascript-sandbox"),
                    OsString::from("run"),
                    OsString::from("61000"),
                    OsString::from("/bin/true"),
                    OsString::from(&out_path),
                ],
                &ops,
            );
            let _ = std::fs::remove_dir_all(&dir);
            assert!(*ops.clear_groups_called.borrow());
            assert_eq!(code, 19);
            return Ok(());
        }

        let report_file =
            std::env::temp_dir().join(format!("ou-launcher-e2e-report-{}", std::process::id()));
        let _ = std::fs::remove_file(&report_file);
        let status = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "launcher::tests::real_process_launcher_to_step_handshake_verifies_clear_groups_and_isolation",
                "--test-threads=1",
            ])
            .env(CHILD_ENV, &report_file)
            .env("ONEUPTIME_RUNNER_KEY", "secret-runner-key")
            .env("TZ", "UTC")
            .status()?;
        assert!(status.success(), "handshake child failed: {status}");
        let report = std::fs::read_to_string(&report_file)?;
        let _ = std::fs::remove_file(&report_file);
        assert!(report.contains("cwd=/\n"), "unexpected report: {report}");
        assert!(
            report.contains("NoNewPrivs:\t1"),
            "step must inherit NoNewPrivs=1: {report}"
        );
        assert!(
            report.contains("runner_key=unset\n"),
            "step must not inherit ONEUPTIME_RUNNER_KEY: {report}"
        );
        assert!(
            report.contains("tz=UTC\n"),
            "step must inherit allowed TZ env: {report}"
        );
        assert!(
            report.contains("prog=/bin/true\n"),
            "step must receive target program: {report}"
        );
        Ok(())
    }
}
