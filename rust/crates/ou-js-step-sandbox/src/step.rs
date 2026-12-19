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
        setrlimit, setsid, umask, Resource, Rlimit, Signal,
    };
    use rustix::thread::set_no_new_privs;
    use std::ffi::OsString;
    use std::os::unix::process::CommandExt as _;
    use std::path::Path;
    use std::process::Command;

    pub(super) fn main(args: Vec<OsString>) -> u8 {
        let identity = getuid().as_raw();
        if !is_sandbox_identity(identity) {
            return exit::REFUSED_CALLER;
        }
        let Some(program) = args.get(1) else {
            return exit::USAGE;
        };
        if !Path::new(program).is_absolute() {
            return exit::USAGE;
        }

        if setsid().is_err() {
            return exit::INTERNAL;
        }
        if !holds_only(identity) {
            return exit::NO_PRIVILEGE;
        }

        // Ended when the launcher ends; and if it ended before that was set, end now.
        let Some(launcher) = getppid() else {
            return exit::INTERNAL;
        };
        if set_parent_process_death_signal(Some(Signal::KILL)).is_err()
            || getppid() != Some(launcher)
        {
            return exit::INTERNAL;
        }

        // Until the launcher holds the step's user, and continues this process.
        if kill_process(getpid(), Signal::STOP).is_err() {
            return exit::INTERNAL;
        }
        // The launcher ended before it could take the step with it.
        if getppid() != Some(launcher) {
            return exit::INTERNAL;
        }

        if set_no_new_privs(true).is_err() || set_sandbox_limits().is_err() {
            return exit::INTERNAL;
        }
        if !holds_only_standard_streams() {
            return exit::INTERNAL;
        }
        if chdir("/").is_err() {
            return exit::INTERNAL;
        }
        umask(rustix::fs::Mode::from_raw_mode(0o077));

        let _not_run = Command::new(program).args(&args[2..]).exec();
        exit::INTERNAL
    }

    /// No core dump, no byte written to a file, and at most [`SANDBOX_PROCESS_LIMIT`] processes
    /// and [`SANDBOX_OPEN_FILE_LIMIT`] open files (`set_sandbox_limits`), each a hard limit too,
    /// or the container's own where it is lower.
    fn set_sandbox_limits() -> rustix::io::Result<()> {
        let limit = |resource: Resource, value: u64| -> rustix::io::Result<()> {
            let value = getrlimit(resource)
                .maximum
                .map_or(value, |maximum| maximum.min(value));
            setrlimit(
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
    fn holds_only_standard_streams() -> bool {
        let listing = format!("/proc/{}/fd", std::process::id());
        let Ok(entries) = std::fs::read_dir("/proc/self/fd") else {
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
