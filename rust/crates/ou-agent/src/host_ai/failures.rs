//! What a person can do about a command that failed on a host, in the words of Node's
//! `HostExecutor` (`describeHostCommandFailure`, `describeHostSilence`): the usual complaints of
//! the host's programs, the exit codes that are answers, and what it means that a program did not
//! end within its time.
//!
//! All of it is fixed words and what the command names, never what a program printed, in which
//! no credential is masked yet.

use crate::resource_ai::GuardedCommand;
use crate::spawn_sandbox::{describe_kill, SandboxCapture};
use ou_resource_policy::ResourceCommandTier;
use std::time::Duration;

const NO_SUCH_UNIT: &str = "No unit of that name is loaded on this host: find its exact name with systemctl list-units --all 'NAME*'.";

/// What systemctl says when there is no systemd to ask, by its release.
const NO_SYSTEMD: [&str; 5] = [
    "system has not been booted with systemd",
    "failed to connect to bus",
    "failed to connect to the bus",
    "failed to connect to system scope bus",
    "failed to connect to the system scope bus",
];

/// The verbs of systemctl that answer with their exit code.
const QUESTIONS: [&str; 4] = ["is-active", "is-failed", "is-enabled", "is-system-running"];

/// The first object `guarded` changes, or `UNIT` for a command that names none.
fn target(guarded: &GuardedCommand) -> &str {
    let first = guarded.policy.targets.first();
    first.map_or("UNIT", String::as_str)
}

/// The processes `guarded` signals, as `ps -p` takes them.
fn pids(guarded: &GuardedCommand) -> String {
    let targets = guarded.policy.targets.iter();
    let pids: Vec<&str> = targets
        .map(|name| name.trim_start_matches("pid:"))
        .collect();
    pids.join(",")
}

/// What to do about `guarded`, which failed as `captured` says, or what its answer means. `None`
/// when there is nothing to add to the program's own words.
pub(super) fn advice(guarded: &GuardedCommand, captured: &SandboxCapture) -> Option<String> {
    if captured.setup_error.is_some() {
        return Some(
            "The agent needs a writable /tmp (its docker-compose.yml mounts a tmpfs there)."
                .to_string(),
        );
    }
    let exit_code = captured.exit_code;
    let has_stdout = !captured.stdout.trim().is_empty();
    let said = captured.stderr.to_lowercase();
    let program = guarded.program.as_str();
    let of_program = match program {
        "systemctl" => about_systemctl(guarded, exit_code, &said),
        "journalctl" if said.contains("no journal files were found") => Some("This host keeps no systemd journal (journald stores nothing here), so journalctl has nothing to read.".to_string()),
        "kill" if said.contains("no such process") => Some(format!("The process is already gone (or the pid is wrong): check with ps -p {}.", pids(guarded))),
        "kill" if said.contains("operation not permitted") => Some("The kernel refused to signal that process.".to_string()),
        "df" if exit_code == Some(1) && has_stdout => Some("df exits 1 when it cannot read one of the filesystems (a stale or hung mount); the lines it printed are still valid.".to_string()),
        _ => None,
    };
    of_program.or_else(|| {
        said.contains("permission denied").then(|| format!("{program} was denied access on the host: the agent must run privileged, as root, with pid: host."))
    })
}

fn about_systemctl(guarded: &GuardedCommand, exit_code: Option<i32>, said: &str) -> Option<String> {
    let says = |any_of: &[&str]| any_of.iter().any(|words| said.contains(words));
    let verb = guarded.policy.verb.as_str();
    if says(&NO_SYSTEMD) {
        return Some("systemctl cannot reach systemd on this host: its pid 1 is not systemd, or systemd's bus is not available, so units cannot be read or managed here.".to_string());
    }
    if says(&["access denied", "interactive authentication required"]) {
        return Some("systemd refused the request: the agent must enter the host's namespaces as root (user: \"0:0\", privileged: true).".to_string());
    }
    let has_no_unit = says(&["unit "]) && says(&["could not be found", "not found", "not loaded"]);
    let has_no_file = says(&["unit file state"]) && says(&["no such file or directory"]);
    if has_no_unit || has_no_file || (verb == "status" && exit_code == Some(4)) {
        return Some(NO_SUCH_UNIT.to_string());
    }
    if says(&["job for "]) && says(&[" failed"]) {
        let action = match verb {
            "reload" | "stop" => verb,
            _ => "start",
        };
        let unit = target(guarded);
        return Some(format!("The unit failed to {action}: read why with systemctl status {unit} -n 50 and journalctl -u {unit} -n 200."));
    }
    if QUESTIONS.contains(&verb) && exit_code.is_some_and(|code| code > 0) {
        return Some(format!("systemctl {verb} answers with its exit code: non-zero means \"no\", and the output says the state. It is an answer, not an error."));
    }
    (verb == "status" && exit_code == Some(3)).then(|| {
        "systemctl status exits 3 when a unit is not active: the output is its status, not an error.".to_string()
    })
}

/// Why `guarded` was stopped at its time limit. A change is never told as one the host did not
/// hear of: stopping the program takes nothing back.
pub(super) fn describe_time_limit(
    guarded: &GuardedCommand,
    timeout: Duration,
    has_printed: bool,
) -> String {
    let program = guarded.program.as_str();
    let killed = describe_kill(timeout);
    if guarded.tier != ResourceCommandTier::Read {
        return match program {
            "systemctl" => format!("{killed}: systemctl was still waiting for systemd to finish the job, and systemd carries on with it: check systemctl status {} to see how it ended.", target(guarded)),
            "kill" => format!("{killed}. The signal may have been sent all the same: check with ps -p {} before sending it again.", pids(guarded)),
            "journalctl" => format!("{killed}. Some of the journal's old files may be gone already: check with journalctl --disk-usage before running it again."),
            _ => format!("{killed}. The change may be made all the same: read what it changes before running it again."),
        };
    }
    if has_printed {
        return killed;
    }
    let silence = match program {
        "systemctl" => "systemd did not answer: the service manager may be busy or hung (systemctl list-jobs shows what it is doing)".to_string(),
        "journalctl" => "journalctl was still reading the journal: narrow it with -u UNIT, a smaller -n or a later --since".to_string(),
        "df" => "df blocks on a filesystem that does not answer (a hung NFS or CIFS mount): df -l reads local filesystems only".to_string(),
        _ => format!("the host did not answer in time: it may be overloaded, or {program} is blocked"),
    };
    format!("{killed}: {program} produced no output at all, so {silence}.")
}
