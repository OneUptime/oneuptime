//! The launcher's step side (`javascript-sandbox-step`): what Node's launcher did in the step's
//! process between `fork` and `execve`, as a program of its own, since Rust forks only to run a
//! program.
//!
//! ```text
//! javascript-sandbox-step <program> [arguments...]
//! ```
//!
//! The launcher ([`crate::launcher`]) runs it as the step's user, from its own folder, in `/`,
//! with no supplementary group and the environment the launcher allows. It needs no privilege
//! and has none: the image installs it root's, mode 0755, never setuid. In turn it:
//!
//! 1. starts a session of its own, so the step has no terminal and is no group's member but its
//!    own;
//! 2. proves it is the step's user and nothing else, for good: every user and group id is the
//!    step's, it is in no supplementary group, and it cannot become root again (71 otherwise);
//! 3. has the kernel kill it when the launcher ends (`PR_SET_PDEATHSIG`), and ends at once if
//!    the launcher has ended already;
//! 4. stops itself, until the launcher holds the step's user and continues it: from then on the
//!    launcher's end would end it, and the Runner's end the launcher's. Only the launcher can
//!    continue it: no other process of the step's user exists, and none shares its session;
//! 5. may gain no privilege by running a program (`no_new_privs`), dumps no core, writes no byte
//!    to a file (`RLIMIT_FSIZE` 0: pipes are not files), starts at most 256 processes and opens
//!    at most 1024 files;
//! 6. holds its standard input, output and error and nothing else: a descriptor the Runner held
//!    without close-on-exec would reach it here, so it refuses to run beside one (70);
//! 7. runs `<program>` (by its full path) in `/`, with an umask of 077.
//!
//! The parent-death signal, the session, `no_new_privs` and the limits hold for `<program>` and
//! everything it starts. Anyone but a step's user is refused (66): it is the launcher's alone.

use std::ffi::OsString;

/// The most processes a step's user may run at once: threads count as processes here
/// (`SANDBOX_PROCESS_LIMIT`).
pub const SANDBOX_PROCESS_LIMIT: u64 = 256;

/// The most files a step's process may hold open at once (`SANDBOX_OPEN_FILE_LIMIT`).
pub const SANDBOX_OPEN_FILE_LIMIT: u64 = 1024;

/// Runs the step side with `args` (its own name first). Returns only when it ran nothing: its
/// exit code.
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
    use super::{SANDBOX_OPEN_FILE_LIMIT, SANDBOX_PROCESS_LIMIT};
    use crate::exit;
    use crate::identity::{holds_only, is_sandbox_identity};
    use rustix::process::{
        chdir, getpid, getppid, getrlimit, getuid, kill_process, set_parent_process_death_signal,
        setrlimit, setsid, umask, Pid, Resource, Rlimit, Signal,
    };
    use rustix::thread::set_no_new_privs;
    use std::ffi::OsString;
    use std::os::unix::process::CommandExt as _;
    use std::path::Path;
    use std::process::Command;

    pub(super) trait StepOps {
        fn uid(&self) -> u32;
        fn setsid(&self) -> bool;
        fn holds_only(&self, identity: u32) -> bool;
        fn ppid(&self) -> Option<Pid>;
        fn set_pdeathsig_kill(&self) -> bool;
        fn stop_self(&self) -> bool;
        fn set_no_new_privs(&self) -> bool;
        fn set_sandbox_limits(&self) -> bool;
        fn holds_only_standard_streams(&self) -> bool;
        fn chdir_root(&self) -> bool;
        fn set_umask_077(&self);
        fn exec_program(&self, program: &OsString, args: &[OsString]) -> u8;
    }

    pub(super) struct RealStepOps;

    impl StepOps for RealStepOps {
        fn uid(&self) -> u32 {
            getuid().as_raw()
        }

        fn setsid(&self) -> bool {
            setsid().is_ok()
        }

        fn holds_only(&self, identity: u32) -> bool {
            holds_only(identity)
        }

        fn ppid(&self) -> Option<Pid> {
            getppid()
        }

        fn set_pdeathsig_kill(&self) -> bool {
            set_parent_process_death_signal(Some(Signal::KILL)).is_ok()
        }

        fn stop_self(&self) -> bool {
            kill_process(getpid(), Signal::STOP).is_ok()
        }

        fn set_no_new_privs(&self) -> bool {
            set_no_new_privs(true).is_ok()
        }

        fn set_sandbox_limits(&self) -> bool {
            set_sandbox_limits().is_ok()
        }

        fn holds_only_standard_streams(&self) -> bool {
            holds_only_standard_streams()
        }

        fn chdir_root(&self) -> bool {
            chdir("/").is_ok()
        }

        fn set_umask_077(&self) {
            umask(rustix::fs::Mode::from_raw_mode(0o077));
        }

        fn exec_program(&self, program: &OsString, args: &[OsString]) -> u8 {
            let _not_run = Command::new(program).args(args).exec();
            exit::INTERNAL
        }
    }

    pub(super) fn main(args: Vec<OsString>) -> u8 {
        main_with(args, &RealStepOps)
    }

    pub(super) fn main_with(args: Vec<OsString>, ops: &dyn StepOps) -> u8 {
        let identity = ops.uid();
        if !is_sandbox_identity(identity) {
            return exit::REFUSED_CALLER;
        }
        let Some(program) = args.get(1) else {
            return exit::USAGE;
        };
        if !Path::new(program).is_absolute() {
            return exit::USAGE;
        }

        if !ops.setsid() {
            return exit::INTERNAL;
        }
        if !ops.holds_only(identity) {
            return exit::NO_PRIVILEGE;
        }

        // Ended when the launcher ends; and if it ended before that was set, end now.
        let Some(launcher) = ops.ppid() else {
            return exit::INTERNAL;
        };
        if !ops.set_pdeathsig_kill() || ops.ppid() != Some(launcher) {
            return exit::INTERNAL;
        }

        // Until the launcher holds the step's user, and continues this process.
        if !ops.stop_self() {
            return exit::INTERNAL;
        }
        // The launcher ended before it could take the step with it.
        if ops.ppid() != Some(launcher) {
            return exit::INTERNAL;
        }

        if !ops.set_no_new_privs() || !ops.set_sandbox_limits() {
            return exit::INTERNAL;
        }
        if !ops.holds_only_standard_streams() {
            return exit::INTERNAL;
        }
        if !ops.chdir_root() {
            return exit::INTERNAL;
        }
        ops.set_umask_077();

        ops.exec_program(program, &args[2..])
    }

    /// No core dump, no byte written to a file, and at most [`SANDBOX_PROCESS_LIMIT`] processes
    /// and [`SANDBOX_OPEN_FILE_LIMIT`] open files (`set_sandbox_limits`), each a hard limit too,
    /// or the container's own where it is lower.
    pub(super) fn set_sandbox_limits() -> rustix::io::Result<()> {
        apply_sandbox_limits(|resource| getrlimit(resource).maximum, setrlimit)
    }

    pub(super) fn apply_sandbox_limits(
        get_max: impl Fn(Resource) -> Option<u64>,
        mut set_limit: impl FnMut(Resource, Rlimit) -> rustix::io::Result<()>,
    ) -> rustix::io::Result<()> {
        let mut limit = |resource: Resource, value: u64| -> rustix::io::Result<()> {
            let value = get_max(resource).map_or(value, |maximum| maximum.min(value));
            set_limit(
                resource,
                Rlimit {
                    current: Some(value),
                    maximum: Some(value),
                },
            )
        };
        limit(Resource::Core, 0)?;
        limit(Resource::Fsize, 0)?;
        limit(Resource::Nproc, SANDBOX_PROCESS_LIMIT)?;
        limit(Resource::Nofile, SANDBOX_OPEN_FILE_LIMIT)
    }

    /// Whether this process holds no file but its standard input, output and error. The
    /// listing's own descriptor, open while it is read, is `/proc/<pid>/fd` itself.
    pub(super) fn holds_only_standard_streams() -> bool {
        holds_only_standard_streams_in(Path::new("/proc/self/fd"), std::process::id())
    }

    pub(super) fn holds_only_standard_streams_in(fd_dir: &Path, pid: u32) -> bool {
        let listing = format!("/proc/{pid}/fd");
        let Ok(entries) = std::fs::read_dir(fd_dir) else {
            return false;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return false;
            };
            let Some(fd) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                return false;
            };
            if fd <= 2 {
                continue;
            }
            match std::fs::read_link(entry.path()) {
                Ok(target) if target == Path::new(&listing) => {}
                _ => return false,
            }
        }
        true
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::exit;
    use rustix::process::{getrlimit, Pid, Resource};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::path::Path;
    use std::process::Command;

    struct FakeStepOps {
        uid: u32,
        setsid_ok: bool,
        holds_only_ok: bool,
        ppids: RefCell<VecDeque<Option<Pid>>>,
        pdeathsig_ok: bool,
        stop_self_ok: bool,
        no_new_privs_ok: bool,
        limits_ok: bool,
        streams_ok: bool,
        chdir_ok: bool,
        exec_code: u8,
        trace: RefCell<Vec<&'static str>>,
    }

    impl FakeStepOps {
        fn healthy() -> Self {
            let pid = Pid::from_raw(4242);
            Self {
                uid: 61_000,
                setsid_ok: true,
                holds_only_ok: true,
                ppids: RefCell::new(VecDeque::from([pid, pid, pid])),
                pdeathsig_ok: true,
                stop_self_ok: true,
                no_new_privs_ok: true,
                limits_ok: true,
                streams_ok: true,
                chdir_ok: true,
                exec_code: 0,
                trace: RefCell::new(Vec::new()),
            }
        }
    }

    impl linux::StepOps for FakeStepOps {
        fn uid(&self) -> u32 {
            self.uid
        }

        fn setsid(&self) -> bool {
            self.trace.borrow_mut().push("setsid");
            self.setsid_ok
        }

        fn holds_only(&self, _identity: u32) -> bool {
            self.trace.borrow_mut().push("holds_only");
            self.holds_only_ok
        }

        fn ppid(&self) -> Option<Pid> {
            self.ppids.borrow_mut().pop_front().flatten()
        }

        fn set_pdeathsig_kill(&self) -> bool {
            self.trace.borrow_mut().push("pdeathsig");
            self.pdeathsig_ok
        }

        fn stop_self(&self) -> bool {
            self.trace.borrow_mut().push("stop_self");
            self.stop_self_ok
        }

        fn set_no_new_privs(&self) -> bool {
            self.trace.borrow_mut().push("no_new_privs");
            self.no_new_privs_ok
        }

        fn set_sandbox_limits(&self) -> bool {
            self.trace.borrow_mut().push("limits");
            self.limits_ok
        }

        fn holds_only_standard_streams(&self) -> bool {
            self.trace.borrow_mut().push("streams");
            self.streams_ok
        }

        fn chdir_root(&self) -> bool {
            self.trace.borrow_mut().push("chdir");
            self.chdir_ok
        }

        fn set_umask_077(&self) {
            self.trace.borrow_mut().push("umask");
        }

        fn exec_program(&self, _program: &OsString, _args: &[OsString]) -> u8 {
            self.trace.borrow_mut().push("exec");
            self.exec_code
        }
    }

    fn valid_args() -> Vec<OsString> {
        vec![
            OsString::from("javascript-sandbox-step"),
            OsString::from("/usr/bin/node"),
            OsString::from("script.js"),
        ]
    }

    #[test]
    fn step_main_refuses_non_sandbox_caller_and_enforces_every_guard_in_order() {
        // Real process is not a sandbox UID -> REFUSED_CALLER.
        assert_eq!(main(valid_args()), exit::REFUSED_CALLER);

        // Happy path runs every hardening step in exact security order.
        let ops = FakeStepOps::healthy();
        assert_eq!(linux::main_with(valid_args(), &ops), 0);
        assert_eq!(
            *ops.trace.borrow(),
            vec![
                "setsid",
                "holds_only",
                "pdeathsig",
                "stop_self",
                "no_new_privs",
                "limits",
                "streams",
                "chdir",
                "umask",
                "exec",
            ]
        );

        // Argument validation.
        assert_eq!(
            linux::main_with(vec![OsString::from("step")], &FakeStepOps::healthy()),
            exit::USAGE
        );
        assert_eq!(
            linux::main_with(
                vec![OsString::from("step"), OsString::from("relative/prog")],
                &FakeStepOps::healthy()
            ),
            exit::USAGE
        );

        // Non-sandbox caller uid.
        let mut ops = FakeStepOps::healthy();
        ops.uid = 1000;
        assert_eq!(linux::main_with(valid_args(), &ops), exit::REFUSED_CALLER);

        // setsid failure -> INTERNAL.
        let mut ops = FakeStepOps::healthy();
        ops.setsid_ok = false;
        assert_eq!(linux::main_with(valid_args(), &ops), exit::INTERNAL);

        // holds_only failure -> NO_PRIVILEGE.
        let mut ops = FakeStepOps::healthy();
        ops.holds_only_ok = false;
        assert_eq!(linux::main_with(valid_args(), &ops), exit::NO_PRIVILEGE);

        // Missing ppid -> INTERNAL.
        let ops = FakeStepOps::healthy();
        *ops.ppids.borrow_mut() = VecDeque::from([None]);
        assert_eq!(linux::main_with(valid_args(), &ops), exit::INTERNAL);

        // pdeathsig failure -> INTERNAL.
        let mut ops = FakeStepOps::healthy();
        ops.pdeathsig_ok = false;
        assert_eq!(linux::main_with(valid_args(), &ops), exit::INTERNAL);

        // Launcher died before pdeathsig check (reparented to PID 1) -> INTERNAL.
        let ops = FakeStepOps::healthy();
        *ops.ppids.borrow_mut() = VecDeque::from([Pid::from_raw(4242), Pid::from_raw(1)]);
        assert_eq!(linux::main_with(valid_args(), &ops), exit::INTERNAL);

        // SIGSTOP failure -> INTERNAL.
        let mut ops = FakeStepOps::healthy();
        ops.stop_self_ok = false;
        assert_eq!(linux::main_with(valid_args(), &ops), exit::INTERNAL);

        // Launcher died while step was stopped -> INTERNAL.
        let ops = FakeStepOps::healthy();
        *ops.ppids.borrow_mut() =
            VecDeque::from([Pid::from_raw(4242), Pid::from_raw(4242), Pid::from_raw(1)]);
        assert_eq!(linux::main_with(valid_args(), &ops), exit::INTERNAL);

        // no_new_privs / limits / leaked FD / chdir / exec failures -> INTERNAL.
        let mut ops = FakeStepOps::healthy();
        ops.no_new_privs_ok = false;
        assert_eq!(linux::main_with(valid_args(), &ops), exit::INTERNAL);

        let mut ops = FakeStepOps::healthy();
        ops.limits_ok = false;
        assert_eq!(linux::main_with(valid_args(), &ops), exit::INTERNAL);

        let mut ops = FakeStepOps::healthy();
        ops.streams_ok = false;
        assert_eq!(linux::main_with(valid_args(), &ops), exit::INTERNAL);

        let mut ops = FakeStepOps::healthy();
        ops.chdir_ok = false;
        assert_eq!(linux::main_with(valid_args(), &ops), exit::INTERNAL);

        let mut ops = FakeStepOps::healthy();
        ops.exec_code = exit::INTERNAL;
        assert_eq!(linux::main_with(valid_args(), &ops), exit::INTERNAL);
    }

    #[test]
    fn apply_sandbox_limits_clamps_to_container_maximum_and_propagates_errors() {
        let mut applied = Vec::new();
        let res = linux::apply_sandbox_limits(
            |resource| match resource {
                Resource::Nproc => Some(128),
                Resource::Nofile => Some(4096),
                _ => None,
            },
            |resource, limit| {
                applied.push((resource, limit.current, limit.maximum));
                Ok(())
            },
        );
        assert!(res.is_ok());
        assert_eq!(
            applied,
            vec![
                (Resource::Core, Some(0), Some(0)),
                (Resource::Fsize, Some(0), Some(0)),
                (Resource::Nproc, Some(128), Some(128)),
                (
                    Resource::Nofile,
                    Some(SANDBOX_OPEN_FILE_LIMIT),
                    Some(SANDBOX_OPEN_FILE_LIMIT),
                ),
            ]
        );

        let err = linux::apply_sandbox_limits(
            |_| None,
            |resource, _| {
                if resource == Resource::Fsize {
                    Err(rustix::io::Errno::PERM)
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(err, Err(rustix::io::Errno::PERM));
    }

    #[test]
    fn real_sandbox_limits_and_standard_stream_checks_work_in_subprocess(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const CHILD_MODE: &str = "OU_JS_SANDBOX_STEP_CHILD";

        if let Ok(mode) = std::env::var(CHILD_MODE) {
            match mode.as_str() {
                "streams" => {
                    assert!(!linux::holds_only_standard_streams_in(
                        Path::new("/nonexistent-fd-dir"),
                        1
                    ));
                    let extra = std::fs::File::open("/dev/null")?;
                    assert!(!linux::holds_only_standard_streams());
                    drop(extra);
                    let real = linux::RealStepOps;
                    let _ = linux::StepOps::setsid(&real);
                    assert!(!linux::StepOps::holds_only(&real, 61_000));
                    assert!(linux::StepOps::ppid(&real).is_some());
                    assert!(linux::StepOps::set_pdeathsig_kill(&real));
                    assert!(linux::StepOps::set_no_new_privs(&real));
                    assert!(linux::StepOps::chdir_root(&real));
                    linux::StepOps::set_umask_077(&real);
                    assert_eq!(
                        linux::StepOps::exec_program(
                            &real,
                            &OsString::from("/nonexistent-oneuptime-step-binary"),
                            &[],
                        ),
                        exit::INTERNAL
                    );
                    crate::launcher::detach_streams_for_test();
                    assert!(linux::StepOps::holds_only_standard_streams(&real));
                }
                "limits" => {
                    assert!(linux::set_sandbox_limits().is_ok());
                    assert_eq!(getrlimit(Resource::Core).maximum, Some(0));
                    assert_eq!(getrlimit(Resource::Fsize).maximum, Some(0));
                    assert!(getrlimit(Resource::Nproc)
                        .maximum
                        .is_some_and(|v| v <= SANDBOX_PROCESS_LIMIT));
                    assert!(getrlimit(Resource::Nofile)
                        .maximum
                        .is_some_and(|v| v <= SANDBOX_OPEN_FILE_LIMIT));
                }
                other => return Err(format!("unexpected test child mode: {other}").into()),
            }
            return Ok(());
        }

        // Also cover a non-numeric entry in a synthetic fd directory.
        let tmp = std::env::temp_dir().join(format!("ou-step-fd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp)?;
        std::fs::write(tmp.join("not-a-number"), b"")?;
        assert!(!linux::holds_only_standard_streams_in(
            &tmp,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);

        let exe = std::env::current_exe()?;
        let streams_status = Command::new(&exe)
            .args([
                "--exact",
                "step::tests::real_sandbox_limits_and_standard_stream_checks_work_in_subprocess",
                "--test-threads=1",
            ])
            .env(CHILD_MODE, "streams")
            .status()?;
        assert!(
            streams_status.success(),
            "child streams verification failed: {streams_status}"
        );

        // `RLIMIT_FSIZE = 0` prevents writing regular files at exit (including `.profraw` under
        // `cargo-llvm-cov`), so point `LLVM_PROFILE_FILE` at `/dev/null` for the limits child.
        let limits_status = Command::new(&exe)
            .args([
                "--exact",
                "step::tests::real_sandbox_limits_and_standard_stream_checks_work_in_subprocess",
                "--test-threads=1",
            ])
            .env(CHILD_MODE, "limits")
            .env("LLVM_PROFILE_FILE", "/dev/null")
            .status()?;
        assert!(
            limits_status.success(),
            "child limits verification failed: {limits_status}"
        );
        Ok(())
    }
}
