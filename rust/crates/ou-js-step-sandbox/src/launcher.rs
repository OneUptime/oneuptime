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
    use rustix::thread::{set_no_new_privs, set_thread_res_gid, set_thread_res_uid};
    use std::ffi::{OsStr, OsString};
    use std::fs::OpenOptions;
    use std::os::unix::process::CommandExt as _;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::Duration;

    pub(super) fn main(args: Vec<OsString>) -> u8 {
        if is_sandbox_identity(getuid().as_raw()) || is_sandbox_identity(getgid().as_raw()) {
            return exit::REFUSED_CALLER;
        }
        let words: Vec<Option<&str>> = args.iter().skip(1).map(|arg| arg.to_str()).collect();
        match words.as_slice() {
            [Some("check")] => check(),
            [Some("reap"), identity] => match identity.and_then(parse_identity) {
                Some(identity) => reap(identity),
                None => exit::IDENTITY_OUT_OF_RANGE,
            },
            [Some("run"), identity, _, ..] => match identity.and_then(parse_identity) {
                Some(identity) => run(identity, &args[3], &args[4..]),
                None => exit::IDENTITY_OUT_OF_RANGE,
            },
            _ => exit::USAGE,
        }
    }

    /// The step side, beside this program's own file (`/usr/lib/oneuptime-runner` in the image),
    /// when it is there.
    fn step_side() -> Option<PathBuf> {
        let path = std::env::current_exe()
            .ok()?
            .with_file_name(crate::STEP_SIDE_NAME);
        std::fs::metadata(&path)
            .ok()
            .filter(std::fs::Metadata::is_file)
            .map(|_| path)
    }

    /// Whether a step can be started here: the step side is installed, and this process can
    /// switch to a step's user. It does, and ends.
    fn check() -> u8 {
        if step_side().is_none() {
            return exit::INTERNAL;
        }
        if switch_identity(SANDBOX_IDENTITY_MIN) {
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
    fn reap(identity: u32) -> u8 {
        if !switch_identity(identity) {
            return exit::NO_PRIVILEGE;
        }
        for _ in 0..REAP_ROUNDS {
            let _ = kill_process_group(Pid::INIT, Signal::KILL);
            std::thread::sleep(Duration::from_millis(5));
        }
        0
    }

    fn run(identity: u32, program: &OsStr, args: &[OsString]) -> u8 {
        let caller_uid = getuid();
        let caller_gid = getgid();
        let Some(runner) = getppid() else {
            return exit::INTERNAL;
        };
        if !Path::new(program).is_absolute() {
            return exit::USAGE;
        }
        let Some(step_side) = step_side() else {
            return exit::INTERNAL;
        };

        // What the step's process inherits: no privilege it could gain by running a program,
        // however that program is installed, and files only its own user may read.
        if set_no_new_privs(true).is_err() {
            return exit::INTERNAL;
        }
        umask(rustix::fs::Mode::from_raw_mode(0o077));

        // As the step's user, with no supplementary group: the switch happens in the step's
        // process before it runs the step side, and fails there without the privilege to make it.
        let started = Command::new(&step_side)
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
        let child = match started {
            Ok(child) => child,
            Err(error) if Errno::from_io_error(&error) == Some(Errno::PERM) => {
                return exit::NO_PRIVILEGE;
            }
            Err(_) => return exit::INTERNAL,
        };
        let step = Pid::from_child(&child);

        // The step side stops itself once this process's end would end it, and before it runs
        // anything of the step's.
        match wait(step, WaitOptions::UNTRACED) {
            Waited::Stopped => {}
            Waited::Ended(code) => return code,
        }

        // This process gives up root and holds the step's user, so the user that ran it may end
        // it, and its end ends the step's process (the kernel sends the parent-death signal with
        // the dying parent's own credentials); and it ends when that user's process ends. Then it
        // lets the step go on.
        if !hold_step(caller_uid, caller_gid, identity) {
            let _ = kill_process(step, Signal::KILL);
            let _ = wait(step, WaitOptions::empty());
            return exit::INTERNAL;
        }
        if set_parent_process_death_signal(Some(Signal::KILL)).is_err() || getppid() != Some(runner)
        {
            return exit::INTERNAL;
        }
        if kill_process(step, Signal::CONT).is_err() {
            return exit::INTERNAL;
        }

        // Its copies of the step's streams are closed, so the Runner reads the end of the step's
        // output when the step's process closes it.
        detach_streams();

        match wait(step, WaitOptions::empty()) {
            Waited::Ended(code) => code,
            Waited::Stopped => exit::INTERNAL,
        }
    }

    /// This process, while the step runs (`hold_step`): the caller's group, the caller's user as
    /// its real user and the step's user as its effective and saved one, and no capability (a
    /// change of user away from root clears them all). With the caller's real user the caller
    /// may signal it; with the step's effective user its death may signal the step.
    fn hold_step(caller_uid: Uid, caller_gid: Gid, identity: u32) -> bool {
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
        let listing = format!("/proc/{}/fd", std::process::id());
        let fds: Vec<i32> = match std::fs::read_dir("/proc/self/fd") {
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
        };
        for fd in fds {
            let _ = nix::unistd::close(fd);
        }
    }

    enum Waited {
        Stopped,
        Ended(u8),
    }

    /// Waits for `step` to stop (with [`WaitOptions::UNTRACED`]) or end, and says which: an
    /// end with its exit code, or 128 and the signal that ended it.
    fn wait(step: Pid, options: WaitOptions) -> Waited {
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
    use std::os::fd::AsRawFd as _;
    #[cfg(target_os = "linux")]
    use std::path::Path;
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
}
