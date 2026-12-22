//! What keeps a global Runner's JavaScript step from the Runner and from every other step: the
//! three programs the Runner's image installs in [`SANDBOX_DIRECTORY`] (Node's
//! `packages/Runner/Utils/JavaScriptSandbox/Native`), and what the Runner reads of them.
//!
//! A global Runner runs every project's JavaScript steps beside the AI code fixes it takes, with
//! its own key and, during a fix, a repository's token. Each step runs in a process of its own
//! (`ou-runbook`'s `js_step_process`), and around that process:
//!
//! - [`launcher`] (`javascript-sandbox`), installed setuid root and runnable by the Runner's group
//!   alone, starts it as a user of its own ([`identity`]), which owns nothing, is in no group and
//!   is no other running step's: the kernel then keeps it from the Runner's environment, memory,
//!   signals and private files, the Runner's key among them, and from every other step's. The
//!   launcher holds the step so that the Runner may end it, and the step ends with it; and before
//!   a step's user goes to another step, the launcher kills whatever that user still runs.
//! - [`step`] (`javascript-sandbox-step`), the launcher's other half, which the launcher starts as
//!   the step's user, holds that process to a session of its own, the step's user alone, no
//!   privilege it could ever regain, no core dump, no byte written to a file, and its standard
//!   streams only, then runs the step.
//! - [`no_network`] (`javascript-sandbox-no-network`), which needs no privilege, runs the step
//!   under a seccomp filter that lets it open no socket of any kind, so code that got out of the
//!   step's interpreter reaches nothing by itself. The Runner makes the step's HTTP requests.
//!
//! None of them holds `unsafe` code of its own: their system calls go through `rustix` and
//! `seccompiler`. Each is Linux's alone; built for another system, each refuses to run.

pub mod identity;
pub mod launcher;
pub mod no_network;
pub mod step;

/// Where the Runner's image installs the three programs (`rust/Dockerfile.runner`).
pub const SANDBOX_DIRECTORY: &str = "/usr/lib/oneuptime-runner";

/// The launcher, as the image installs it (`SANDBOX_LAUNCHER_PATH`).
pub const LAUNCHER_PATH: &str = "/usr/lib/oneuptime-runner/javascript-sandbox";

/// The no-network filter, as the image installs it (`SANDBOX_NO_NETWORK_PATH`).
pub const NO_NETWORK_PATH: &str = "/usr/lib/oneuptime-runner/javascript-sandbox-no-network";

/// The launcher's step side's name: the launcher runs the file of this name beside its own.
pub const STEP_SIDE_NAME: &str = "javascript-sandbox-step";

/// What the three programs exit with when they do not run what they were asked to: Node's
/// launcher's and filter's codes.
pub mod exit {
    /// Called with arguments it does not take.
    pub const USAGE: u8 = 64;
    /// Asked to run a step as a user outside the sandbox's users.
    pub const IDENTITY_OUT_OF_RANGE: u8 = 65;
    /// Called by a user it does not serve: the launcher by a step's user, the step side by anyone
    /// else.
    pub const REFUSED_CALLER: u8 = 66;
    /// Something else failed; nothing was run.
    pub const INTERNAL: u8 = 70;
    /// The container does not let the launcher switch users.
    pub const NO_PRIVILEGE: u8 = 71;
    /// The kernel or the container does not let a process filter its own system calls.
    pub const NO_FILTER: u8 = 72;
}

/// The exit code a program's [`std::process::ExitStatus`] stands for, as the launcher passes on
/// a step's: its own code, or 128 and the signal that ended it.
pub fn exit_code_of(code: Option<i32>, signal: Option<i32>) -> Option<u8> {
    if let Some(code) = code {
        return u8::try_from(code).ok();
    }
    signal.and_then(|signal| u8::try_from(128 + signal).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_of_maps_codes_signals_and_out_of_range_values() {
        assert_eq!(exit_code_of(Some(0), None), Some(0));
        assert_eq!(exit_code_of(Some(42), None), Some(42));
        assert_eq!(exit_code_of(Some(255), None), Some(255));
        assert_eq!(exit_code_of(Some(7), Some(9)), Some(7));
        assert_eq!(exit_code_of(Some(-1), None), None);
        assert_eq!(exit_code_of(Some(256), None), None);
        assert_eq!(exit_code_of(None, Some(9)), Some(137));
        assert_eq!(exit_code_of(None, Some(15)), Some(143));
        assert_eq!(exit_code_of(None, Some(128)), None);
        assert_eq!(exit_code_of(None, Some(-200)), None);
        assert_eq!(exit_code_of(None, None), None);
    }
}
