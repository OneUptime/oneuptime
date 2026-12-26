//! The executor for Ceph clusters (Node's `CephExecutor`): the `ceph` CLI in the sandbox that
//! every command runs in, as the Ceph client that was made for the agent. What that client's
//! caps allow is the hard limit.
//!
//! - How ceph connects is the agent's alone: every command line begins with its ceph.conf, its
//!   keyring, its client and a connect timeout. A command's words follow as they were sent, and
//!   one that holds another option of ceph's own does not run.
//! - The settings and both files are checked before a command starts: what is wrong with them
//!   is said with what to do about it, and nothing runs.
//! - After ceph's own reason for a failure stands what to change. A change that was ended before
//!   ceph answered may have been carried out, and says so.

mod connection;
mod posture;
mod words;

pub(crate) use connection::start_warning;
pub(crate) use posture::probe_posture;

use crate::ai_agent::ingest::as_sentence;
use crate::resource_ai::{
    exec_result_from_capture, never_ran, refusal_prefix, GuardedCommand,
    ResourceCommandExecutionResult,
};
use crate::spawn_sandbox::{
    self, describe_kill, SandboxCapture, SandboxRequest, DEFAULT_SPAWN_PATH, MAX_OUTPUT_BYTES,
};
use connection::CephConnection;
use ou_config::EnvSource;
use ou_resource_policy::ceph::CEPH_OUTPUT_FORMATS;
use ou_resource_policy::{AiResourceType, ResourceCommandTier};
use std::time::Duration;

/// The one program this executor starts.
const CEPH_PROGRAM: &str = "ceph";

/// The words with a dash in front that a command may hold: its output format, and what
/// `ceph orch ps` takes.
const COMMAND_OPTIONS: [&str; 8] = [
    "-s",
    "-f",
    "--format",
    "--daemon_type",
    "--daemon-type",
    "--service_name",
    "--service-name",
    "--refresh",
];

/// Why the executor refuses a command that every check of the guard allowed: nothing is started.
pub(crate) fn prepare_refusal(env: &EnvSource, guarded: &GuardedCommand) -> Option<String> {
    prepare(env, guarded).err()
}

/// Runs one guarded ceph command, for at most `limit`.
pub(crate) async fn execute(
    env: &EnvSource,
    guarded: &GuardedCommand,
    binary: &str,
    limit: Duration,
) -> ResourceCommandExecutionResult {
    let connection = match prepare(env, guarded) {
        Ok(connection) => connection,
        Err(refusal) => return never_ran(refusal),
    };
    let seconds = connect_seconds(limit);
    let captured = run(&connection, binary, &guarded.args, seconds, limit).await;
    told(&connection, guarded.tier, binary, limit, captured)
}

/// How ceph connects for a command, or why the command does not run (`prepare`).
fn prepare(env: &EnvSource, guarded: &GuardedCommand) -> Result<CephConnection, String> {
    let refused = refusal_prefix(Some(guarded.resource_type));
    let (program, shown) = (&guarded.program, &guarded.display_command);
    if program != CEPH_PROGRAM {
        let kind = guarded.resource_type.info().wire_name;
        return Err(format!("{refused}: this executor runs ceph for a Ceph cluster only, not \"{program}\" for a {kind}."));
    }
    if let Some(word) = foreign_option(&guarded.args) {
        return Err(format!("{refused}: \"{word}\" is an option to ceph itself, and the agent alone chooses the cluster, client, keyring and files ceph uses (it passes --conf, --keyring, --id and --connect-timeout), so \"{shown}\" does not run."));
    }
    let connection = CephConnection::from_env(env);
    match connection.problem() {
        Some(problem) => Err(format!(
            "{refused}: it cannot connect to the Ceph cluster as configured. {problem}"
        )),
        None => Ok(connection),
    }
}

/// The first option among a command's words that is not a command's to choose. The policy lets
/// none through; ceph is not started with one whatever the policy says.
fn foreign_option(words: &[String]) -> Option<&str> {
    let is_a_commands = |word: &str| {
        let format = word.strip_prefix("--format=");
        COMMAND_OPTIONS.contains(&word)
            || format.is_some_and(|format| CEPH_OUTPUT_FORMATS.contains(&format))
    };
    let mut words = words.iter().map(String::as_str);
    words.find(|word| word.starts_with('-') && !is_a_commands(word))
}

/// How long ceph may try to connect: half of the command's time and ten seconds at most, so that
/// it ends by itself and says why.
fn connect_seconds(limit: Duration) -> u64 {
    (limit.as_secs() / 2).clamp(1, 10)
}

/// Runs ceph as the agent's client. Its environment is a PATH and a private home, nothing of the
/// agent's: ceph puts what `CEPH_ARGS` holds in front of every command line.
async fn run(
    connection: &CephConnection,
    binary: &str,
    words: &[String],
    connect_seconds: u64,
    limit: Duration,
) -> SandboxCapture {
    let request = SandboxRequest {
        binary: binary.to_string(),
        args: connection.arguments(connect_seconds, words),
        private_dirs: Vec::new(),
        timeout: limit,
        max_output_bytes: MAX_OUTPUT_BYTES,
    };
    let captured = spawn_sandbox::capture(&request, |paths| {
        let home = paths.job.home().display().to_string();
        [("PATH", DEFAULT_SPAWN_PATH.to_string()), ("HOME", home)]
            .map(|(name, value)| (name.to_string(), value))
            .to_vec()
    });
    let mut captured = captured.await;
    captured.stderr =
        words::without_search_for_other_keyrings(&captured.stderr, &connection.keyring.path);
    captured
}

/// What came of a command, as OneUptime keeps it: a failure's reason, then what to change.
fn told(
    connection: &CephConnection,
    tier: ResourceCommandTier,
    binary: &str,
    limit: Duration,
    captured: SandboxCapture,
) -> ResourceCommandExecutionResult {
    let is_change = tier != ResourceCommandTier::Read;
    let was_ended = captured.timed_out || captured.signaled;
    let failure = words::classify(&captured.stderr, &connection.keyring.path);
    let printed_nothing = captured.stdout.trim().is_empty() && captured.stderr.trim().is_empty();
    // A change that heard nothing may have reached the cluster all the same.
    let never_answered = captured.timed_out && printed_nothing && !is_change;
    let has_run = captured.setup_error.is_none() && captured.spawn_error.is_none();
    let mut result = exec_result_from_capture(
        AiResourceType::CephCluster,
        CEPH_PROGRAM,
        binary,
        limit,
        captured,
    );
    if never_answered {
        let killed = describe_kill(limit);
        let silence = words::what_silence_means(connection);
        result.error = Some(format!(
            "{killed}: ceph produced no output at all, so {silence}."
        ));
    }
    let advice = if was_ended {
        is_change.then(|| words::MAY_HAVE_CHANGED.to_string())
    } else {
        failure.map(|failure| words::advice(failure, connection, is_change))
    };
    if let Some(advice) = advice.filter(|_| has_run) {
        let with_advice = |reason: String| format!("{} {advice}", as_sentence(&reason));
        result.error = result.error.map(with_advice);
    }
    result
}

#[cfg(test)]
pub(crate) mod tests;
