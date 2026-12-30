//! `oneuptime doctor --kubernetes`: the doctor of a OneUptime Helm release,
//! from any computer with kubectl, with the ids, levels and words
//! `diagnose.sh` gives its findings, printed as `npm run doctor` prints its
//! own (DoctorOutput.js), and with `--json` the report of
//! `DoctorReport.schema.json` (`tool: "oneuptime-doctor"`):
//!
//! - whether kubectl reaches the cluster, the namespace OneUptime runs in
//!   (the one whose pods are labelled `appname=oneuptime`, when none is
//!   named) and its release, and what Kubernetes lets this kubeconfig do;
//! - each pod: containers that cannot start, crash, are killed for memory,
//!   restart or are not ready, with how their last run ended and the last
//!   lines of its log; evicted pods; volumes that would not mount; the
//!   conditions of the nodes they run on;
//! - the migrate Job of an upgrade, the PersistentVolumeClaims, the
//!   HorizontalPodAutoscalers, and what the chart found in the values;
//! - OneUptime's own checks, asked inside the app pod with `oneuptime
//!   in-container doctor`, which presents the key the pod runs with and
//!   prints the answer, never the key;
//! - whether the address people open reaches this OneUptime from this
//!   computer, with a certificate it trusts;
//! - whether the gateway Service's OTLP over gRPC port (`nginx.ports.otlpGrpc`)
//!   answers with a grpc-status from inside the app pod (`oneuptime
//!   in-container otlp-grpc`, as `diagnose.sh` asks it), and from this
//!   computer when the Service has an external address (#13104);
//! - with `--logs`, the errors each component logged.
//!
//! A check the server can make itself goes into OneUptime Health, not here:
//! this doctor and `diagnose.sh` both print what OneUptime Health finds
//! (#13105).
//!
//! It exits 0 when nothing is to fix, 1 when something is, and 2 when a
//! check could not run, or none could, as `diagnose.sh` does.
//!
//! Each kubectl call gives up after a minute, and one that runs a command in
//! the app pod after 40 seconds (`KUBECTL_TIMEOUT_MS`, `EXEC_TIMEOUT_MS`):
//! a kubectl that hangs, on a cluster that stopped answering or an auth
//! plugin that waits, is said as one that did not finish in time.

mod findings;
mod run;

pub use findings::{
    address_from_here_findings, chart_findings_of, request_from_here, AddressAnswer,
};
pub use run::{otlp_grpc_env_of, otlp_grpc_service_of, run, GatewayEnv, OtlpGrpcService};

use findings::*;

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::finding::{
    quiet_lines_of, report_finding_of, report_id_of, summary_of, Finding, Level, Report, Skipped,
    Target,
};
use super::server::{
    products_findings_with_words, server_findings_with_words, skipped_of, ServerWords,
};
use crate::console::Console;
use crate::http::{Answer, Asked};
use crate::in_container::APP_ANSWER_MARK;
use crate::in_container_diagnose::{
    ask_otlp_grpc, otlp_grpc_finding_of, OtlpGrpcAnswer, OtlpGrpcArgs, OtlpGrpcFinding,
};
use crate::runner::{Command, Finished, Runner};

/// The command that runs this doctor again, in its fixes.
pub const DOCTOR_COMMAND: &str = "oneuptime doctor --kubernetes";
/// Where the Kubernetes guide explains what to check.
pub const KUBERNETES_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/kubernetes#troubleshooting";
/// What a run that checks nothing ends with.
pub const NOTHING_CHECKED: &str = "Nothing could be checked.";
/// How long the address may take to answer this computer.
const ADDRESS_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one kubectl call may take (`KUBECTL_TIMEOUT_MS`).
pub const KUBECTL_TIMEOUT: Duration = Duration::from_secs(60);
/// How long one command in the app pod may take, whose own requests give up
/// at 20 seconds (`EXEC_TIMEOUT_MS`).
pub const EXEC_TIMEOUT: Duration = Duration::from_secs(40);
/// The name of the gateway Service's OTLP over gRPC port (`KUBERNETES_PORT_NAME`).
const OTLP_GRPC_PORT_NAME: &str = "otlp-grpc";
/// From this many restarts, a container that restarts is worth a look.
const RESTARTS_WORTH_A_LOOK: i64 = 5;
/// A restart in the last hour is worth a look, a kill for memory in the last day.
const RECENT_RESTART_SECONDS: i64 = 60 * 60;
const RECENT_OOM_SECONDS: i64 = 24 * 60 * 60;
/// A pod Running but not Ready for longer than this is to fix.
const NOT_READY_AFTER_SECONDS: i64 = 300;
/// A migrate Job that runs longer than this is worth a look.
const MIGRATE_SLOW_AFTER_SECONDS: i64 = 900;
/// A volume that would not mount in the last hour.
const RECENT_MOUNT_SECONDS: i64 = 60 * 60;
/// How many lines of a stopped container's log are shown, and how many
/// errors of a component's with `--logs`.
const CRASH_LOG_LINES: usize = 20;
const LOG_ERRORS_SHOWN: usize = 10;
/// How far back `--logs` reads, unless `--since` says.
pub const DEFAULT_SINCE: &str = "1h";
/// How the migrate Job's refusal of an upgrade that skips a major version
/// starts, and the words before the major versions it says to take in turn.
const MAJOR_SKIP_REFUSAL_WORDS: &str = "Refusing to skip multiple major versions";
const MAJOR_SKIP_STEPS_WORDS: &str = "one major version at a time (";

const CRASHING_REASONS: [&str; 6] = [
    "CrashLoopBackOff",
    "RunContainerError",
    "Error",
    "OOMKilled",
    "ContainerCannotRun",
    "StartError",
];
const PULL_REASONS: [&str; 4] = [
    "ErrImagePull",
    "ImagePullBackOff",
    "ErrImageNeverPull",
    "InvalidImageName",
];
const NOT_CREATED_REASONS: [&str; 5] = [
    "CreateContainerConfigError",
    "CreateContainerError",
    "PreCreateHookError",
    "PreStartHookError",
    "PostStartHookError",
];

/// What each access check needs, for the findings that name what it leaves out.
const EXEC_CHECKS: &str =
    "OneUptime's own checks, and the address people open as OneUptime knows it";
const LOGS_CHECKS: &str = "each OneUptime component's log, and the log of a container that stopped";
const EVENTS_CHECKS: &str =
    "why a pod waits for a node or is not ready, and volumes that would not mount";
const PVCS_CHECKS: &str = "the PersistentVolumeClaims";

/// Options of `oneuptime doctor --kubernetes`.
#[derive(Debug, Clone)]
pub struct KubernetesDoctorArgs {
    /// The namespace OneUptime runs in (`-n`); found when not given.
    pub namespace: Option<String>,
    /// The Helm release (`-r`); read from the app pod's labels when not given.
    pub release: Option<String>,
    /// The kubectl context (`--kube-context`, or the CLI's `--context`).
    pub context: Option<String>,
    /// The one component whose logs `--logs` reads.
    pub component: Option<String>,
    /// Print the report as JSON, and nothing else.
    pub json: bool,
    /// Print only what needs attention.
    pub quiet: bool,
    /// List the checks that passed too.
    pub all: bool,
    /// Show the errors each component logged.
    pub logs: bool,
    /// How far back `--logs` reads (`30m`, `6h`, `2d`, `1h30m`).
    pub since: String,
    /// Why the run cannot go on as asked, from [`options_of`]: an option
    /// it does not take, or one with no value.
    pub problem: Option<OptionProblem>,
    /// How long one kubectl call may take: [`KUBECTL_TIMEOUT`].
    pub kubectl_timeout: Duration,
    /// How long one command in the app pod may take: [`EXEC_TIMEOUT`].
    pub exec_timeout: Duration,
}

/// An option a run does not take, or one given no value (`optionsOf`'s
/// `{ problem, fix }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionProblem {
    /// What is wrong.
    pub problem: String,
    /// What to do, when there is more to say than `--help`.
    pub fix: Option<String>,
}

impl Default for KubernetesDoctorArgs {
    fn default() -> Self {
        Self {
            namespace: None,
            release: None,
            context: None,
            component: None,
            json: false,
            quiet: false,
            all: false,
            logs: false,
            since: DEFAULT_SINCE.to_string(),
            problem: None,
            kubectl_timeout: KUBECTL_TIMEOUT,
            exec_timeout: EXEC_TIMEOUT,
        }
    }
}

/// npm run doctor's options that make no sense here: they fix, or find a
/// reference in, a Docker Compose host.
const COMPOSE_OPTIONS: [&str; 3] = ["--fix", "--yes", "--reference"];

/// The options of a run, from its arguments as `oneuptime doctor` passes
/// them on. One it does not take, or with no value, is the run's `problem`,
/// and then only `--json` and `--quiet` are read, as the run reads them.
/// `--json` wins over `--quiet`.
pub fn options_of(argv: &[String]) -> KubernetesDoctorArgs {
    let mut options = KubernetesDoctorArgs::default();
    let refused = |problem: String, fix: Option<String>| {
        let json = argv.iter().any(|argument| argument == "--json");
        KubernetesDoctorArgs {
            json,
            quiet: !json && argv.iter().any(|argument| argument == "--quiet"),
            problem: Some(OptionProblem { problem, fix }),
            ..KubernetesDoctorArgs::default()
        }
    };
    let mut index = 0;
    while index < argv.len() {
        let argument = argv[index].as_str();
        let name = match argument.find('=') {
            Some(equals) if argument.starts_with("--") => &argument[..equals],
            _ => argument,
        };
        let field = match name {
            "-n" | "--namespace" => Some(&mut options.namespace),
            "-r" | "--release" => Some(&mut options.release),
            "--context" | "--kube-context" => Some(&mut options.context),
            "--component" => Some(&mut options.component),
            _ => None,
        };
        if field.is_some() || name == "--since" {
            let value = if name == argument {
                index += 1;
                argv.get(index).map(String::as_str)
            } else {
                Some(&argument[name.len() + 1..])
            };
            let Some(value) = value.filter(|value| !value.is_empty() && !value.starts_with('-'))
            else {
                return refused(format!("{name} needs a value."), None);
            };
            match field {
                Some(field) => *field = Some(value.to_string()),
                None => options.since = value.to_string(),
            }
            // --since and --component read the logs too, as diagnose.sh's.
            if name == "--since" || name == "--component" {
                options.logs = true;
            }
            index += 1;
            continue;
        }
        match argument {
            "--json" => options.json = true,
            "--quiet" => options.quiet = true,
            "--all" => options.all = true,
            "--logs" => options.logs = true,
            "--bundle" => {
                // From the OneUptime it checks, as the Kubernetes guide says: GitHub's copy names neither its host nor its release.
                return refused(
                    "--bundle is diagnose.sh's on Kubernetes: it gathers the pods' logs and descriptions, the Helm values and OneUptime's own report into one archive.".to_string(),
                    Some("Download diagnose.sh from your OneUptime, curl -fsSL https://<your OneUptime>/install/diagnose -o diagnose.sh (from https://oneuptime.com/install/diagnose while yours does not answer), run bash diagnose.sh --bundle, with -n and -r as here, and attach the archive it writes.".to_string()),
                );
            }
            _ if COMPOSE_OPTIONS.contains(&name) => {
                return refused(
                    format!("{name} is npm run doctor's, on Docker Compose, so it goes with oneuptime doctor --compose, not --kubernetes."),
                    Some(format!("Run {DOCTOR_COMMAND} without it.")),
                );
            }
            _ => {
                return refused(
                    format!("{argument} is not an option of {DOCTOR_COMMAND}."),
                    None,
                );
            }
        }
        index += 1;
    }
    let Some(since) = logs_since_of(&options.since) else {
        return refused(
            format!(
                "--since {} is not a time to read the logs from.",
                options.since
            ),
            Some(
                "Give how far back to read, such as --since 30m, --since 6h or --since 2d."
                    .to_string(),
            ),
        );
    };
    options.since = since;
    options.quiet = options.quiet && !options.json;
    options
}

/// `logsSinceOf`: a `--since` kubectl reads, as diagnose.sh's
/// `logs_since_of`: 30m, 6h, 90s, days as hours (2d is 48h), or kubectl's
/// own 1h30m. `None` for anything else.
pub fn logs_since_of(given: &str) -> Option<String> {
    if let Some((digits, unit)) = simple_duration_of(given, &['d', 'h', 'm', 's']) {
        let count: u64 = digits.parse().ok()?;
        if count == 0 {
            return None;
        }
        return Some(if unit == 'd' {
            format!("{}h", count.saturating_mul(24))
        } else {
            format!("{count}{unit}")
        });
    }
    (is_go_duration(given) && given.bytes().any(|byte| (b'1'..=b'9').contains(&byte)))
        .then(|| given.to_string())
}

/// `^([0-9]+)([units])$`: the digits and the unit.
fn simple_duration_of<'a>(text: &'a str, units: &[char]) -> Option<(&'a str, char)> {
    let unit = text.chars().last()?;
    let digits = &text[..text.len() - unit.len_utf8()];
    (units.contains(&unit) && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some((digits, unit))
}

/// `^([0-9]+(\.[0-9]+)?[hms])+$`.
fn is_go_duration(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut at = 0;
    if bytes.is_empty() {
        return false;
    }
    while at < bytes.len() {
        let start = at;
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
        }
        if at == start {
            return false;
        }
        if at < bytes.len() && bytes[at] == b'.' {
            at += 1;
            let fraction = at;
            while at < bytes.len() && bytes[at].is_ascii_digit() {
                at += 1;
            }
            if at == fraction {
                return false;
            }
        }
        if at >= bytes.len() || !matches!(bytes[at], b'h' | b'm' | b's') {
            return false;
        }
        at += 1;
    }
    true
}

/// `logsWindowWords`: a `--since` in words, as diagnose.sh's
/// `logs_window_words`: "in the last hour", "in the last 6 hours", "in the
/// last 2 days", "in the last 1h30m".
pub fn logs_window_words(since: &str) -> String {
    let Some((digits, unit)) = simple_duration_of(since, &['h', 'm', 's']) else {
        return format!("in the last {since}");
    };
    let Ok(mut count) = digits.parse::<u64>() else {
        return format!("in the last {since}");
    };
    let mut unit = match unit {
        'h' => "hour",
        'm' => "minute",
        _ => "second",
    };
    if unit == "hour" && count >= 48 && count % 24 == 0 {
        count /= 24;
        unit = "day";
    }
    if count == 1 {
        format!("in the last {unit}")
    } else {
        format!("in the last {count} {unit}s")
    }
}

/// `oneLine`: one line of text, at most `limit` characters.
fn one_line(text: &str, limit: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > limit {
        format!("{}...", collapsed.chars().take(limit).collect::<String>())
    } else {
        collapsed
    }
}

/// `spanWords`: how long a number of seconds is, for a person.
fn span_words(seconds: i64) -> String {
    if seconds < 120 {
        format!("{seconds} seconds")
    } else if seconds < 7200 {
        format!("{} minutes", seconds / 60)
    } else if seconds < 172_800 {
        format!("{} hours", seconds / 3600)
    } else {
        format!("{} days", seconds / 86_400)
    }
}

/// `secondsSince`: seconds from a Kubernetes time to now, `None` for none.
fn seconds_since(time: &str, now: DateTime<Utc>) -> Option<i64> {
    let at = DateTime::parse_from_rfc3339(time.trim()).ok()?;
    let millis = (now - at.with_timezone(&Utc)).num_milliseconds();
    Some(millis.div_euclid(1000).max(0))
}

/// `ERROR_WORDS`: a line that reports an error, as `npm run doctor` and
/// `diagnose.sh` find one.
fn has_error_words(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
    [
        "error",
        "fatal",
        "exception",
        "panic",
        "failed",
        "unhandled",
    ]
    .iter()
    .any(|word| {
        lower.match_indices(word).any(|(at, _)| {
            let after = at + word.len();
            (at == 0 || !is_word(bytes[at - 1])) && (after >= bytes.len() || !is_word(bytes[after]))
        })
    })
}

/// `STACK_FRAME`: a line of a stack trace, `^\s+at `.
fn is_stack_frame(line: &str) -> bool {
    line.starts_with(char::is_whitespace) && line.trim_start().starts_with("at ")
}

/// `DATED_LINE`: a log line that carries its own time.
fn is_dated_line(text: &str) -> bool {
    let chars: Vec<char> = text.chars().take(19).collect();
    let digit = |at: usize| chars.get(at).is_some_and(char::is_ascii_digit);
    let not_digit = |at: usize| chars.get(at).is_some_and(|c| !c.is_ascii_digit());
    chars.len() == 19
        && (0..4).all(digit)
        && not_digit(4)
        && (5..7).all(digit)
        && not_digit(7)
        && (8..10).all(digit)
        && matches!(chars.get(10), Some('T' | ' '))
        && (11..13).all(digit)
        && chars.get(13) == Some(&':')
        && (14..16).all(digit)
        && chars.get(16) == Some(&':')
        && (17..19).all(digit)
}

/// The first `count` characters of `text`, as `slice(0, count)` takes them.
fn head(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

/// A value as a template literal shows it.
fn shown(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Whether JavaScript takes the value for true.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `Number(value) || 0`, of a count.
fn count_of(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|n| n as i64))
            .unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn text_at<'a>(value: &'a Value, path: &[&str]) -> &'a str {
    path.iter()
        .try_fold(value, |at, key| at.get(*key))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |at, key| at.get(*key))
}

/// `itemsOf`.
fn items_of(json: Option<&Value>) -> &[Value] {
    json.and_then(|value| value.get("items"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// `nameOf`.
fn name_of(object: &Value) -> &str {
    text_at(object, &["metadata", "name"])
}

fn label_of<'a>(object: &'a Value, key: &str) -> &'a str {
    at(object, &["metadata", "labels", key])
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// `isOneUptimePod`: labelled so, or of the release (its datastores'
/// operators' pods too).
fn is_oneuptime_pod(pod: &Value, release: &str) -> bool {
    label_of(pod, "appname") == "oneuptime"
        || label_of(pod, "app.kubernetes.io/instance") == release
        || label_of(pod, "cnpg.io/cluster") == format!("{release}-postgresql-cnpg")
        || label_of(pod, "clickhouse.altinity.com/chi") == format!("{release}-clickhouse-altinity")
}

/// `componentOf`: its app label without `<release>-` (app, probe-one), else
/// what its operator names it.
fn component_of(pod: &Value, release: &str) -> String {
    let app = label_of(pod, "app");
    if let Some(component) = app.strip_prefix(&format!("{release}-")) {
        return component.to_string();
    }
    if label_of(pod, "cnpg.io/cluster") == format!("{release}-postgresql-cnpg") {
        return "postgresql".to_string();
    }
    if label_of(pod, "clickhouse.altinity.com/chi") == format!("{release}-clickhouse-altinity") {
        return "clickhouse".to_string();
    }
    [label_of(pod, "app.kubernetes.io/name"), app, name_of(pod)]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// `conditionOf`.
fn condition_of<'a>(object: &'a Value, kind: &str) -> Option<&'a Value> {
    at(object, &["status", "conditions"])
        .and_then(Value::as_array)?
        .iter()
        .find(|condition| condition.get("type").and_then(Value::as_str) == Some(kind))
}

/// `readyPodOf`: the first pod of a component whose Ready condition is
/// True, else the first Running one.
fn ready_pod_of<'a>(pods: &'a [Value], release: &str, component: &str) -> Option<&'a Value> {
    let running: Vec<&Value> = pods
        .iter()
        .filter(|pod| {
            is_oneuptime_pod(pod, release)
                && component_of(pod, release) == component
                && text_at(pod, &["status", "phase"]) == "Running"
                && !is_truthy(at(pod, &["metadata", "deletionTimestamp"]))
        })
        .collect();
    running
        .iter()
        .find(|pod| {
            condition_of(pod, "Ready").and_then(|ready| ready.get("status"))
                == Some(&Value::from("True"))
        })
        .or_else(|| running.first())
        .copied()
}

/// An event of the namespace (`eventsOf`).
#[derive(Debug, Clone)]
struct Event {
    kind: String,
    name: String,
    reason: String,
    time: String,
    message: String,
}

/// `eventsOf`: the namespace's events, the latest first. The scheduler's
/// have an eventTime and no lastTimestamp.
fn events_of(json: Option<&Value>) -> Vec<Event> {
    let mut events: Vec<Event> = items_of(json)
        .iter()
        .map(|event| Event {
            kind: text_at(event, &["involvedObject", "kind"]).to_string(),
            name: text_at(event, &["involvedObject", "name"]).to_string(),
            reason: text_at(event, &["reason"]).to_string(),
            time: [
                text_at(event, &["lastTimestamp"]),
                text_at(event, &["eventTime"]),
                text_at(event, &["firstTimestamp"]),
                text_at(event, &["metadata", "creationTimestamp"]),
            ]
            .into_iter()
            .find(|time| !time.is_empty())
            .unwrap_or_default()
            .to_string(),
            message: one_line(text_at(event, &["message"]), 300),
        })
        .collect();
    events.sort_by(|a, b| b.time.cmp(&a.time));
    events
}

/// `latestEventOf`: the message of the latest event about a kind's object,
/// with a reason, whose message holds `holding`; empty for none.
fn latest_event_of(
    events: &[Event],
    kind: &str,
    name: &str,
    reason: Option<&str>,
    holding: Option<&str>,
) -> String {
    events
        .iter()
        .find(|event| {
            event.kind == kind
                && event.name == name
                && reason.is_none_or(|reason| event.reason == reason)
                && holding.is_none_or(|holding| event.message.contains(holding))
        })
        .map(|event| event.message.clone())
        .unwrap_or_default()
}

/// `skippedFinding`: a check that could not run, worth a look, and one of
/// the report's `skipped`.
fn skipped_finding(id: &str, component: &str, message: String, fix: String) -> Finding {
    with_component(Finding::warn(id, message, fix), component)
}

fn with_component(mut entry: Finding, component: &str) -> Finding {
    entry.component = Some(component.to_string());
    entry
}

fn with_details(mut entry: Finding, details: Vec<String>) -> Finding {
    entry.details = details;
    entry
}

/// `whyOf`: why a kubectl call failed, in kubectl's own words: its first
/// line that is not its notice of the container it chose, a warning, or a
/// log line of its own.
fn why_of(result: &Finished) -> String {
    if result.did_time_out() {
        return "kubectl did not finish in time".to_string();
    }
    if let Some(error) = &result.error {
        return if error == "not-found" {
            "kubectl is not on PATH".to_string()
        } else {
            error.clone()
        };
    }
    result
        .stderr
        .split('\n')
        .map(str::trim)
        .find(|line| {
            !line.is_empty()
                && !line.starts_with("Defaulted container ")
                && !line.starts_with("Warning: ")
                && !is_klog_line(line)
        })
        .map_or_else(
            || "kubectl gave no reason".to_string(),
            |said| one_line(said, 300),
        )
}

/// `[IWEF]\d{4} `: a log line of kubectl's own (#13099).
fn is_klog_line(line: &str) -> bool {
    let bytes = line.as_bytes();
    bytes.len() > 5
        && matches!(bytes[0], b'I' | b'W' | b'E' | b'F')
        && bytes[1..5].iter().all(u8::is_ascii_digit)
        && bytes[5] == b' '
}

/// `isRefused`: whether Kubernetes said no: RBAC, or a policy that turns
/// exec away.
fn is_refused(result: &Finished) -> bool {
    result.stderr.contains("(Forbidden)")
}

/// `jsonOf`.
fn json_of(result: &Finished) -> Option<Value> {
    result
        .succeeded()
        .then(|| serde_json::from_str(&result.stdout).ok())
        .flatten()
}

/// What `oneuptime in-container doctor` printed: the app's answer, or why
/// there was none, with the file it read the key from (`appAnswerOf`).
#[derive(Debug, Clone, PartialEq)]
pub enum AppAnswer {
    /// The key it holds is one the app refuses from every caller, or its
    /// file could not be read: it did not ask.
    Skipped {
        /// `ONEUPTIME_SECRET_FILE`.
        key_file: Option<String>,
        /// Why that file could not be read.
        key_file_error: Option<String>,
    },
    /// It asked, and got no answer: the Node code of why.
    Failed {
        /// The code.
        code: String,
        /// `ONEUPTIME_SECRET_FILE`.
        key_file: Option<String>,
    },
    /// The app answered.
    Answered {
        /// Its answer.
        answer: Answer,
        /// `ONEUPTIME_SECRET_FILE`.
        key_file: Option<String>,
    },
}

/// `appAnswerOf`: the answer on the last line that starts with the mark;
/// `None` when no line has it, so the pod could not run the command.
pub fn app_answer_of(result: &Finished) -> Option<AppAnswer> {
    if result.error.is_some() {
        return None;
    }
    let word = result
        .stdout
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .rev()
        .find_map(|line| line.strip_prefix(APP_ANSWER_MARK))?;
    let said: Value = serde_json::from_str(word).ok()?;
    let said = said.as_object()?;
    let key_file = said
        .get("keyFile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|file| !file.is_empty())
        .map(str::to_string);
    if said.get("skipped") == Some(&Value::Bool(true)) {
        let key_file_error = key_file
            .as_ref()
            .and(said.get("keyFileError"))
            .and_then(Value::as_str)
            .filter(|error| !error.is_empty())
            .map(str::to_string);
        return Some(AppAnswer::Skipped {
            key_file,
            key_file_error,
        });
    }
    if let Some(code) = said.get("error").and_then(Value::as_str) {
        return Some(AppAnswer::Failed {
            code: code.to_string(),
            key_file,
        });
    }
    let status = said.get("status").and_then(Value::as_f64)?;
    let body = match said.get("body") {
        Some(value) if is_truthy(Some(value)) => shown(value),
        _ => String::new(),
    };
    let json = serde_json::from_str(&body).ok();
    Some(AppAnswer::Answered {
        answer: Answer {
            status: status as u16,
            body,
            json,
        },
        key_file,
    })
}

/// ServerFindings.js's `serverFindings` of the app's answer, with the
/// Kubernetes words: the key's file named where the app read its key from it.
pub fn app_server_findings(
    answer: &AppAnswer,
    public_url: Option<&str>,
    words: &ServerWords,
) -> Vec<Finding> {
    match answer {
        AppAnswer::Failed { code, .. } => {
            server_findings_with_words(Some(&Err(code.clone())), public_url, words)
        }
        AppAnswer::Answered {
            answer,
            key_file: Some(key_file),
        } if answer.status == 400 || answer.status == 401 => vec![Finding::warn(
            "server-key-refused",
            format!("OneUptime did not accept ONEUPTIME_SECRET, read from {key_file} (ONEUPTIME_SECRET_FILE) where it runs, so the doctor cannot ask it how it is: OneUptime reads that file only as it starts, and it held another key then."),
            words.key_file_refused_fix.clone(),
        )],
        AppAnswer::Answered { answer, .. } => {
            let asked: Asked = Ok(answer.clone());
            server_findings_with_words(Some(&asked), public_url, words)
        }
        AppAnswer::Skipped {
            key_file: Some(key_file),
            key_file_error: Some(error),
        } => vec![Finding::warn(
            "server-key-file-unreadable",
            format!("Could not ask OneUptime how it is: ONEUPTIME_SECRET_FILE names {key_file}, which could not be read where OneUptime runs ({error})."),
            words.key_file_fix.clone(),
        )],
        AppAnswer::Skipped {
            key_file: Some(key_file),
            key_file_error: None,
        } => vec![Finding::warn(
            "server-key-placeholder",
            format!("Could not ask OneUptime how it is: ONEUPTIME_SECRET, read from {key_file} (ONEUPTIME_SECRET_FILE), is empty or still a value OneUptime ships, and OneUptime refuses that value from every caller."),
            words.key_file_fix.clone(),
        )],
        AppAnswer::Skipped { key_file: None, .. } => vec![Finding::warn(
            "server-key-placeholder",
            words.key_placeholder.clone(),
            words.key_placeholder_fix.clone(),
        )],
    }
}

/// `appExecFailureOf`: why `oneuptime` could not run in the app pod, which
/// Kubernetes did not refuse (that is access-exec-refused), from kubectl's
/// words and the pod's state, in diagnose.sh's words: the words after the
/// pod's name in the finding, and the fix.
fn app_exec_failure_of(
    pod: &Value,
    release: &str,
    namespace: &str,
    result: &Finished,
) -> (String, String) {
    let name = name_of(pod);
    let node = text_at(pod, &["spec", "nodeName"]);
    let ready = condition_of(pod, "Ready");
    let waiting = at(pod, &["status", "containerStatuses"])
        .and_then(Value::as_array)
        .and_then(|statuses| {
            statuses
                .iter()
                .find(|entry| text_at(entry, &["name"]) == format!("{release}-app"))
        })
        .map(|entry| text_at(entry, &["state", "waiting", "reason"]))
        .unwrap_or_default();
    let said = why_of(result);
    let why = if is_exit_code_line(&said) {
        format!("oneuptime printed nothing: {said}")
    } else {
        said
    };
    let again = format!("Then run {DOCTOR_COMMAND} again.");
    if ["error dialing backend", "no preferred addresses", ":10250"]
        .iter()
        .any(|words| why.contains(words))
    {
        let on_node = if node.is_empty() {
            String::new()
        } else {
            format!(" {node}")
        };
        return (
            format!(
                ": the API server could not reach the Kubernetes node it runs on{} ({why})",
                if node.is_empty() {
                    String::new()
                } else {
                    format!(", {node}")
                }
            ),
            format!("Check that node: kubectl get node{on_node}, then kubectl describe node{on_node}. The API server reaches a pod's containers through its node's kubelet (port 10250), for kubectl exec and logs alike: a node that is down or NotReady, or a firewall in between, stops both. {again}"),
        );
    }
    let cause = if ["container not found", "is not running", "stopped container"]
        .iter()
        .any(|words| why.contains(words))
    {
        Some(format!(", whose app container is not running ({why})"))
    } else if !waiting.is_empty() {
        Some(format!(", whose app container is in {waiting} ({why})"))
    } else if ready.is_some_and(|ready| text_at(ready, &["status"]) != "True") {
        Some(format!(", which is not Ready ({why})"))
    } else {
        None
    };
    match cause {
        None => (
            format!(" ({why})"),
            format!("Run {DOCTOR_COMMAND} again. If it fails the same way, kubectl's error says what stopped it."),
        ),
        Some(cause) => (
            cause,
            format!("Read why the app container is not running or not ready: kubectl -n {namespace} describe pod {name}, and its log, kubectl -n {namespace} logs {name} -c {release}-app --previous (the run before its last restart). A crash-looping pod's own finding quotes the error it ended with. {again}"),
        ),
    }
}

/// Whether the app pod has no `oneuptime` to run (`isMissingBinary`): OneUptime ran on Node.js
/// before 19.0.0.
fn has_no_oneuptime(asked: &Finished) -> bool {
    let said = asked.stderr.to_lowercase();
    !asked.succeeded()
        && [
            "executable file not found",
            "exec: \"oneuptime\":",
            "exec: 'oneuptime':",
            "oneuptime: not found",
            "oneuptime: no such file or directory",
        ]
        .iter()
        .any(|words| said.contains(words))
}

/// What is said of an app pod without `oneuptime`: what checks a OneUptime of its version.
fn older_image_finding(pod: &Value, release: &str) -> Finding {
    let app = format!("{release}-app");
    let image = at(pod, &["spec", "containers"])
        .and_then(Value::as_array)
        .and_then(|containers| {
            containers
                .iter()
                .find(|container| text_at(container, &["name"]) == app)
        })
        .map(|container| text_at(container, &["image"]))
        .unwrap_or_default();
    skipped_finding(
        "server-unchecked",
        "app",
        format!("The app pod {} runs an image from before 19.0.0, without the oneuptime program that this CLI asks, so OneUptime could not say how its databases, migrations, queues and setup are", name_of(pod)),
        format!("Check it with the CLI of its version, which can from 18.5.0 on: npx @oneuptime/cli@{} doctor --kubernetes. Or with diagnose.sh, which checks earlier releases too: curl -fsSL https://oneuptime.com/install/diagnose -o diagnose.sh, then bash diagnose.sh.", chart_version_of(image)),
    )
}

/// `^command terminated with exit code \d+$`.
fn is_exit_code_line(said: &str) -> bool {
    said.strip_prefix("command terminated with exit code ")
        .is_some_and(|code| !code.is_empty() && code.bytes().all(|b| b.is_ascii_digit()))
}

/// Runs the doctor against this computer's `kubectl`, with its terminal.
#[cfg(any(test, feature = "testkit"))]
pub async fn main(args: &KubernetesDoctorArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    run(args, &mut console, &crate::runner::SystemRunner, Utc::now()).await
}

#[cfg(test)]
mod tests {
    use super::run::{is_loopback_host, names_missing_context};
    use super::*;

    #[test]
    fn since_is_read_as_diagnose_sh_reads_it() {
        assert_eq!(logs_since_of("2d").as_deref(), Some("48h"));
        assert_eq!(logs_since_of("30m").as_deref(), Some("30m"));
        assert_eq!(logs_since_of("1h30m").as_deref(), Some("1h30m"));
        assert_eq!(logs_since_of("1.5h").as_deref(), Some("1.5h"));
        assert_eq!(logs_since_of("0h"), None);
        assert_eq!(logs_since_of("0h0m"), None);
        assert_eq!(logs_since_of(" 1h"), None);
        assert_eq!(logs_since_of("bogus"), None);
        assert_eq!(logs_window_words("1h"), "in the last hour");
        assert_eq!(logs_window_words("6h"), "in the last 6 hours");
        assert_eq!(logs_window_words("48h"), "in the last 2 days");
        assert_eq!(logs_window_words("1h30m"), "in the last 1h30m");
    }

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_string()).collect()
    }

    fn problem_of(words: &[&str]) -> Option<OptionProblem> {
        options_of(&argv(words)).problem
    }

    #[test]
    fn options_are_read_as_oneuptime_doctor_passes_them_on() {
        let options = options_of(&argv(&[
            "--json",
            "--all",
            "--since",
            "2d",
            "--namespace",
            "ou",
            "--release=ou",
            "--context",
            "prod",
            "--component",
            "app",
        ]));
        assert_eq!(options.problem, None);
        assert!(options.json && options.all && options.logs && !options.quiet);
        assert_eq!(options.since, "48h");
        assert_eq!(options.namespace.as_deref(), Some("ou"));
        assert_eq!(options.release.as_deref(), Some("ou"));
        assert_eq!(options.context.as_deref(), Some("prod"));
        assert_eq!(options.component.as_deref(), Some("app"));
        assert!(options_of(&argv(&["--quiet"])).quiet);
        assert!(!options_of(&argv(&["--json", "--quiet"])).quiet);
    }

    #[test]
    fn an_option_of_docker_compose_or_with_no_value_is_refused() {
        let refused = options_of(&argv(&["--quiet", "--fix", "--bundle"]));
        assert!(refused.quiet);
        assert_eq!(
            refused.problem,
            Some(OptionProblem {
                problem: "--fix is npm run doctor's, on Docker Compose, so it goes with oneuptime doctor --compose, not --kubernetes.".to_string(),
                fix: Some("Run oneuptime doctor --kubernetes without it.".to_string()),
            })
        );
        assert_eq!(
            problem_of(&["--bundle"]).map(|problem| problem.problem),
            Some("--bundle is diagnose.sh's on Kubernetes: it gathers the pods' logs and descriptions, the Helm values and OneUptime's own report into one archive.".to_string())
        );
        assert_eq!(
            problem_of(&["--reference", "abc"]).map(|problem| problem.problem),
            Some("--reference is npm run doctor's, on Docker Compose, so it goes with oneuptime doctor --compose, not --kubernetes.".to_string())
        );
        assert_eq!(
            problem_of(&["--namespace", ""]),
            Some(OptionProblem {
                problem: "--namespace needs a value.".to_string(),
                fix: None,
            })
        );
        assert_eq!(
            problem_of(&["--since", "soon"]).map(|problem| problem.problem),
            Some("--since soon is not a time to read the logs from.".to_string())
        );
        assert_eq!(
            problem_of(&["--verbose"]).map(|problem| problem.problem),
            Some("--verbose is not an option of oneuptime doctor --kubernetes.".to_string())
        );
        let json = options_of(&argv(&["--json", "--fix"]));
        assert!(json.json);
        assert_eq!(json.namespace, None);
    }

    #[test]
    fn error_lines_are_found_by_word_not_by_part_of_one() {
        assert!(has_error_words("ERROR database timeout"));
        assert!(has_error_words("connect failed: refused"));
        assert!(!has_error_words("errors_total=0"));
        assert!(!has_error_words("terrorist"));
        assert!(is_stack_frame("    at Pool.query (pool.js:1)"));
        assert!(!is_stack_frame("at the start"));
        assert!(is_dated_line("2026-12-16T10:00:00Z ERROR x"));
        assert!(!is_dated_line("ERROR x"));
    }

    #[test]
    fn the_chart_version_is_read_from_the_image_tag() {
        assert_eq!(chart_version_of("oneuptime/app:18.7.0"), "18.7.0");
        assert_eq!(
            chart_version_of(
                "registry.example.com:5000/oneuptime/app:enterprise-v18.7.0@sha256:ab"
            ),
            "18.7.0"
        );
        assert_eq!(chart_version_of("oneuptime/app:release"), "<chart version>");
        assert_eq!(chart_version_of("oneuptime/app"), "<chart version>");
    }

    #[test]
    fn the_major_versions_to_take_in_turn_are_read_from_the_refusal() {
        assert_eq!(
            major_steps_of("Refusing to skip multiple major versions: upgrade one major version at a time (v16 -> v17 -> v18)."),
            "v16 -> v17 -> v18"
        );
        assert_eq!(major_steps_of("one major version at a time (soon)"), "");
    }

    #[test]
    fn an_address_proof_is_32_and_64_hex_digits() {
        let proof = format!("{}.{}", "a".repeat(32), "0".repeat(64));
        assert!(is_address_proof(&proof));
        assert!(!is_address_proof("abc.def"));
        assert!(is_loopback_host("localhost:3000"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("localhost.example.com"));
        assert!(names_missing_context(
            "error: context \"prod\" does not exist"
        ));
    }

    #[test]
    fn the_apps_answer_is_read_from_its_marked_line() {
        let finished = Finished::exited(
            0,
            "noise\noneuptime-doctor-answer:{\"status\":200,\"body\":\"{\\\"findings\\\":[]}\"}\n",
        );
        let Some(AppAnswer::Answered { answer, key_file }) = app_answer_of(&finished) else {
            return;
        };
        assert_eq!(answer.status, 200);
        assert_eq!(answer.json, Some(serde_json::json!({ "findings": [] })));
        assert_eq!(key_file, None);
        assert_eq!(app_answer_of(&Finished::exited(0, "nothing marked")), None);
        assert_eq!(
            app_answer_of(&Finished::exited(
                0,
                "oneuptime-doctor-answer:{\"skipped\":true,\"keyFile\":\" /k \",\"keyFileError\":\"ENOENT\"}"
            )),
            Some(AppAnswer::Skipped {
                key_file: Some("/k".to_string()),
                key_file_error: Some("ENOENT".to_string()),
            })
        );
    }

    #[test]
    fn log_errors_carry_the_time_kubectl_put_before_them() {
        let (count, last) = log_errors_of(
            "2026-12-16T10:00:00.123456789Z INFO started\n2026-12-16T10:00:01.5Z {\"level\":\"error\",\"reference\":\"r1\",\"message\":\"db failed\"}\n2026-12-16T10:00:02Z     at frame\n",
            10,
            "pod-a",
        );
        assert_eq!(count, 1);
        assert_eq!(
            last[0].text,
            "2026-12-16 10:00:01 UTC  error [ref r1] db failed"
        );
        assert_eq!(last[0].key, "2026-12-16T10:00:01.500000000");
    }
}
