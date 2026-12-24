//! What the agent sees of its cluster (`probePosture`): which release its daemons run
//! (`ceph versions`) and how it is (`ceph health`), or why it cannot be read.

use super::connection::CephConnection;
use super::{run, words, CEPH_PROGRAM};
use crate::posture::{shown_limit, RawProbe};
use crate::resource_ai::{exec_result_from_capture, redact_output};
use crate::spawn_sandbox::{last_stderr_line, SandboxCapture};
use ou_config::EnvSource;
use ou_resource_policy::AiResourceType;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::time::Duration;

/// How long each of the look's two commands may take, so that the look ends with a reason of
/// its own before the agent gives it up.
pub(super) const LOOK_LIMIT: Duration = Duration::from_secs(12);

/// How long ceph may try to connect for a look.
pub(super) const LOOK_CONNECT_SECONDS: u64 = 5;

/// How many of the raised health checks the agent names.
const MAX_HEALTH_CHECKS: usize = 8;

/// The longest name of a release.
const MAX_RELEASE_LENGTH: usize = 96;

/// The look at the cluster that these settings name.
pub(crate) async fn probe_posture(env: &EnvSource) -> RawProbe {
    look(env, CEPH_PROGRAM, LOOK_LIMIT).await
}

pub(super) async fn look(env: &EnvSource, binary: &str, limit: Duration) -> RawProbe {
    let connection = CephConnection::from_env(env);
    let mut details = vec![
        ("clientId".to_string(), json!(connection.client_id)),
        ("confPath".to_string(), json!(connection.conf.path)),
        ("keyringPath".to_string(), json!(connection.keyring.path)),
    ];
    let answers = match connection.problem() {
        Some(problem) => Err(problem),
        None => answers_of(&connection, binary, limit).await,
    };
    let (versions, health) = match answers {
        Ok(answers) => answers,
        Err(reason) => {
            return RawProbe {
                reach_error: Some(reason),
                details,
                ..RawProbe::default()
            }
        }
    };
    let releases = releases(&versions);
    let (status, checks) = health_of(&health).unzip();
    let is_mixed = (!releases.is_empty()).then_some(releases.len() > 1);
    details.extend([
        ("health".to_string(), json!(status)),
        ("healthChecks".to_string(), json!(checks.flatten())),
        ("mixedVersions".to_string(), json!(is_mixed)),
    ]);
    RawProbe {
        tool_version: shown_releases(&releases),
        reachable: true,
        details,
        ..RawProbe::default()
    }
}

/// What `ceph versions` and `ceph health` answer, asked side by side.
async fn answers_of(
    connection: &CephConnection,
    binary: &str,
    limit: Duration,
) -> Result<(String, String), String> {
    let (versions, health) = tokio::join!(
        ask(connection, binary, "versions", limit),
        ask(connection, binary, "health", limit)
    );
    Ok((versions?, health?))
}

/// What ceph answers to one command, or why the cluster cannot be read.
async fn ask(
    connection: &CephConnection,
    binary: &str,
    command: &str,
    limit: Duration,
) -> Result<String, String> {
    let arguments = [command, "--format", "json"].map(str::to_string);
    let shown = format!("{CEPH_PROGRAM} {command}");
    match run(connection, binary, &arguments, LOOK_CONNECT_SECONDS, limit).await {
        SandboxCapture {
            timed_out: true, ..
        } => {
            let (limit, conf) = (shown_limit(limit), &connection.conf.path);
            Err(format!("The Ceph cluster did not answer {shown} within {limit}: check mon_host in {conf} and the network to the monitors (TCP 3300 and 6789)."))
        }
        SandboxCapture {
            exit_code: Some(0),
            stdout,
            ..
        } => Ok(stdout),
        SandboxCapture {
            exit_code: Some(code),
            stderr,
            ..
        } => {
            if let Some(failure) = words::classify(&stderr, &connection.keyring.path) {
                return Err(words::advice(failure, connection, false));
            }
            let printed = redact_output(AiResourceType::CephCluster, CEPH_PROGRAM, &stderr);
            let reason = match last_stderr_line(&printed) {
                reason if reason.is_empty() => ".".to_string(),
                reason => format!(": {reason}"),
            };
            Err(format!("{shown} failed (exit code {code}){reason}"))
        }
        // It never started, or was ended by a signal: said as for a command.
        ended => {
            let kind = AiResourceType::CephCluster;
            let told = exec_result_from_capture(kind, CEPH_PROGRAM, binary, limit, ended);
            Err(told.error.unwrap_or_default())
        }
    }
}

/// `19.2.3 squid (stable)`, of `ceph version 19.2.3 (c92aebb2...) squid (stable)`: without the
/// commit it was built from.
pub(super) fn release_of(version: &str) -> String {
    let is_commit = |word: &&str| {
        let commit = word
            .strip_prefix('(')
            .and_then(|word| word.strip_suffix(')'));
        commit.is_some_and(|commit| {
            (7..=64).contains(&commit.len()) && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    };
    let version = version.trim();
    let release = match version.strip_prefix("ceph version ") {
        Some(release) => {
            let words: Vec<&str> = release.split(' ').filter(|word| !is_commit(word)).collect();
            words.join(" ")
        }
        None => version.to_string(),
    };
    release.chars().take(MAX_RELEASE_LENGTH).collect()
}

/// The releases that `ceph versions` counts, each with its daemons, the most first: none when
/// that is not what it answered.
pub(super) fn releases(answer: &str) -> Vec<(String, u64)> {
    let Ok(Value::Object(counted)) = serde_json::from_str(answer) else {
        return Vec::new();
    };
    let of_all: Vec<&Map<String, Value>> = match counted.get("overall") {
        Some(Value::Object(overall)) => vec![overall],
        _ => counted.values().filter_map(Value::as_object).collect(),
    };
    let mut daemons: BTreeMap<String, u64> = BTreeMap::new();
    for (version, count) in of_all.into_iter().flatten() {
        let (release, Some(count)) = (release_of(version), count.as_u64()) else {
            continue;
        };
        if !release.is_empty() {
            let counted = daemons.entry(release).or_default();
            *counted = counted.saturating_add(count);
        }
    }
    let mut releases: Vec<(String, u64)> = daemons.into_iter().collect();
    releases.sort_by(|(_, one), (_, other)| other.cmp(one));
    releases
}

/// `ceph 19.2.3 squid (stable)`, or every release with its daemons while the cluster is upgraded.
pub(super) fn shown_releases(releases: &[(String, u64)]) -> Option<String> {
    match releases {
        [] => None,
        [(release, _)] => Some(format!("ceph {release}")),
        releases => {
            let counted = releases.iter().map(|(release, count)| {
                let daemons = if *count == 1 { "daemon" } else { "daemons" };
                format!("{release} ({count} {daemons})")
            });
            Some(format!("ceph {}", counted.collect::<Vec<_>>().join(", ")))
        }
    }
}

/// How the cluster says it is, and the codes of the checks it raised, when it raised any.
pub(super) fn health_of(answer: &str) -> Option<(String, Option<String>)> {
    let answer: Value = serde_json::from_str(answer).ok()?;
    let is_upper = |text: &str| text.bytes().all(|byte| byte.is_ascii_uppercase());
    let is_code = |code: &&String| {
        let is_part = |byte: u8| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_';
        (1..=64).contains(&code.len()) && code.bytes().all(is_part)
    };
    let status = answer.get("status")?.as_str()?;
    let level = status.strip_prefix("HEALTH_")?;
    if !(2..=8).contains(&level.len()) || !is_upper(level) {
        return None;
    }
    let raised = answer.get("checks").and_then(Value::as_object);
    let codes: Vec<&str> = raised
        .into_iter()
        .flat_map(Map::keys)
        .filter(is_code)
        .take(MAX_HEALTH_CHECKS)
        .map(String::as_str)
        .collect();
    let codes = (!codes.is_empty()).then(|| codes.join(", "));
    Some((status.to_string(), codes))
}
