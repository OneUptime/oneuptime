//! `oneuptime doctor --kubernetes` (`Scripts/Install/KubernetesDoctor.js`):
//! the doctor of a OneUptime Helm release, from any computer with kubectl,
//! with the ids, levels and words `diagnose.sh` gives its findings, printed
//! as `npm run doctor` prints its own (DoctorOutput.js), and with `--json`
//! the report of `DoctorReport.schema.json` (`tool: "oneuptime-doctor"`):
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
//! It exits 0 when nothing is to fix, 1 when something is, and 2 when a
//! check could not run, or none could, as `diagnose.sh` does.
//!
//! Each kubectl call gives up after a minute, and one that runs a command in
//! the app pod after 40 seconds (`KUBECTL_TIMEOUT_MS`, `EXEC_TIMEOUT_MS`):
//! a kubectl that hangs, on a cluster that stopped answering or an auth
//! plugin that waits, is said as one that did not finish in time.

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

/// `optionsOf`: the options of a run, from its arguments as `oneuptime
/// doctor` passes them on (`InstallationDoctor.ts`'s `doctorArgvOf`). One
/// it does not take, or with no value, is the run's `problem`, and then
/// only `--json` and `--quiet` are read, as the run reads them. `--json`
/// wins over `--quiet`.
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

/// `^command terminated with exit code \d+$`.
fn is_exit_code_line(said: &str) -> bool {
    said.strip_prefix("command terminated with exit code ")
        .is_some_and(|code| !code.is_empty() && code.bytes().all(|b| b.is_ascii_digit()))
}

/// What a container's log said, read for its finding.
struct CrashRead {
    log: Option<String>,
    log_why_not: Option<String>,
}

/// A container that stopped, as `crashCauseOf` reads it.
struct Stopped<'a> {
    namespace: &'a str,
    pod: &'a str,
    container: &'a str,
    ended_seconds: Option<i64>,
    how: &'a str,
    termination_message: &'a str,
}

/// `crashCauseOf`: why a container stopped, as lines under its finding,
/// and its first error line, for the finding to quote.
fn crash_cause_of(given: &Stopped<'_>, read: CrashRead) -> (Vec<String>, String) {
    let mut details = Vec::new();
    let ended = given
        .ended_seconds
        .map(|seconds| format!(" {} ago", span_words(seconds)))
        .unwrap_or_default();
    if !ended.is_empty() || !given.how.is_empty() {
        let how = if given.how.is_empty() {
            String::new()
        } else {
            format!(" with {}", given.how)
        };
        details.push(format!("Its last run ended{ended}{how}."));
    }
    let message_lines: Vec<&str> = given
        .termination_message
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .collect();
    let left: Vec<String> = message_lines[message_lines.len().saturating_sub(5)..]
        .iter()
        .map(|line| one_line(line, 300))
        .collect();
    if !left.is_empty() {
        details.push("The message it left:".to_string());
        details.extend(left.iter().map(|line| format!("  {line}")));
    }
    let mut errors: Vec<String> = Vec::new();
    match read.log {
        None => details.push(
            read.log_why_not
                .unwrap_or_else(|| "Its log could not be read.".to_string()),
        ),
        Some(log) => {
            let lines: Vec<&str> = log
                .split('\n')
                .filter(|line| !line.trim().is_empty())
                .collect();
            errors = lines
                .iter()
                .filter(|line| has_error_words(line) && !is_stack_frame(line))
                .map(|line| (*line).to_string())
                .collect();
            if !lines.is_empty() {
                details.push(format!(
                    "Its last lines, errors first (kubectl -n {} logs {} -c {} --previous):",
                    given.namespace, given.pod, given.container
                ));
                let mut shown_lines: Vec<String> = Vec::new();
                let last = &lines[lines.len().saturating_sub(CRASH_LOG_LINES)..];
                for line in errors
                    .iter()
                    .map(String::as_str)
                    .take(5)
                    .chain(last.iter().copied())
                {
                    let text = one_line(line, 300);
                    if !shown_lines.contains(&text) && shown_lines.len() < CRASH_LOG_LINES {
                        shown_lines.push(text);
                    }
                }
                details.extend(shown_lines.iter().map(|line| format!("  {line}")));
            }
        }
    }
    if errors.is_empty() {
        errors = left
            .into_iter()
            .filter(|line| has_error_words(line))
            .collect();
    }
    let line = errors
        .first()
        .map(|line| one_line(line, 300))
        .unwrap_or_default();
    (details, line)
}

/// What stops the namespace's pods, and the nodes they run on.
struct PodSignals {
    findings: Vec<Finding>,
    nodes: Vec<String>,
}

/// `podSignalFindings`: what stops the namespace's pods, container by
/// container, as diagnose.sh's `check_pod_signals` finds it. `read_crash`
/// reads the log of a container's run before this one.
fn pod_signal_findings(
    pods: &[Value],
    events: &[Event],
    now: DateTime<Utc>,
    namespace: &str,
    can_list_events: bool,
    read_crash: &mut dyn FnMut(&str, &str) -> CrashRead,
) -> PodSignals {
    let ns = namespace;
    let mut findings = Vec::new();
    let mut nodes: Vec<String> = Vec::new();
    let mut waiting_pods: Vec<String> = Vec::new();
    let mut evicted: Vec<String> = Vec::new();
    for pod in pods {
        let name = name_of(pod);
        let phase = text_at(pod, &["status", "phase"]);
        if phase == "Failed" && text_at(pod, &["status", "reason"]) == "Evicted" {
            let why = one_line(text_at(pod, &["status", "message"]), 200);
            evicted.push(format!(
                "{name} ({})",
                if why.is_empty() { "evicted" } else { &why }
            ));
        }
        if phase == "Succeeded"
            || phase == "Failed"
            || is_truthy(at(pod, &["metadata", "deletionTimestamp"]))
        {
            continue;
        }
        if phase == "Pending" {
            waiting_pods.push(name.to_string());
        }
        let node = text_at(pod, &["spec", "nodeName"]);
        if !node.is_empty() && !nodes.iter().any(|known| known == node) {
            nodes.push(node.to_string());
        }
        let mut is_flagged = false;
        let statuses = |key: &str| {
            at(pod, &["status", key])
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
        };
        let containers = statuses("initContainerStatuses")
            .iter()
            .map(|entry| (true, entry))
            .chain(
                statuses("containerStatuses")
                    .iter()
                    .map(|entry| (false, entry)),
            );
        for (is_init, entry) in containers {
            let container = text_at(entry, &["name"]);
            let kind = if is_init {
                "Init container"
            } else {
                "Container"
            };
            let last_state = at(entry, &["lastState", "terminated"]);
            let restarts = count_of(entry.get("restartCount"));
            let mut waiting = text_at(entry, &["state", "waiting", "reason"]).to_string();
            let waiting_message = text_at(entry, &["state", "waiting", "message"]);
            let terminated = text_at(entry, &["state", "terminated", "reason"]);
            let last_reason = last_state
                .map(|state| text_at(state, &["reason"]))
                .unwrap_or_default();
            if is_init && !terminated.is_empty() && terminated != "Completed" && waiting.is_empty()
            {
                waiting = terminated.to_string();
            }
            let mut how = match last_state.and_then(|state| state.get("exitCode")) {
                None | Some(Value::Null) => String::new(),
                Some(code) => format!("exit code {}", shown(code)),
            };
            if !last_reason.is_empty() && last_reason != "Error" {
                how = if how.is_empty() {
                    last_reason.to_string()
                } else {
                    format!("{how} ({last_reason})")
                };
            }
            let ended_seconds = last_state
                .map(|state| text_at(state, &["finishedAt"]))
                .and_then(|time| seconds_since(time, now));
            let times = if restarts == 1 {
                "once".to_string()
            } else {
                format!("{restarts} times")
            };
            let termination_message = last_state
                .map(|state| text_at(state, &["message"]))
                .unwrap_or_default();
            let stopped = Stopped {
                namespace: ns,
                pod: name,
                container,
                ended_seconds,
                how: &how,
                termination_message,
            };
            let mut is_crashing = false;
            if CRASHING_REASONS.contains(&waiting.as_str()) {
                is_flagged = true;
                is_crashing = true;
                if last_reason != "OOMKilled" {
                    let (details, line) = crash_cause_of(&stopped, read_crash(name, container));
                    let said = format!(
                        "{}{}",
                        if how.is_empty() {
                            String::new()
                        } else {
                            format!(": its last run ended with {how}")
                        },
                        if line.is_empty() {
                            String::new()
                        } else {
                            format!(". Its log says: {line}")
                        }
                    );
                    findings.push(with_details(
                        if is_init {
                            with_component(Finding::fix(
                                "init-container-crashing",
                                format!("{name}: {kind} {container} is in {waiting}, so the pod never starts{said}"),
                                format!("Read why it stopped: kubectl -n {ns} logs {name} -c {container} --previous. OneUptime's init containers wait for PostgreSQL, ClickHouse or Valkey: one that keeps failing has not reached them."),
                            ), name)
                        } else {
                            with_component(Finding::fix(
                                "container-crashing",
                                format!("{name}: {kind} {container} is in {waiting}{said}"),
                                format!("Read why it stopped: kubectl -n {ns} logs {name} -c {container} --previous, and kubectl -n {ns} describe pod {name}. It is usually a setting or Secret it needs, a migration that failed, or a database it cannot reach."),
                            ), name)
                        },
                        details,
                    ));
                    continue;
                }
            }
            if PULL_REASONS.contains(&waiting.as_str()) {
                is_flagged = true;
                let message = if waiting_message.is_empty() {
                    String::new()
                } else {
                    format!(": {}", one_line(waiting_message, 300))
                };
                findings.push(with_component(Finding::fix(
                    "image-pull-failing",
                    format!("{name}: {kind} {container} cannot pull its image ({waiting}){message}"),
                    format!("Check the image it names: image.tag and image.registry in values.yaml (global.imageRegistry when you mirror images, as an air-gapped install does), and that its node may pull from that registry (imagePullSecrets for a private one). kubectl -n {ns} describe pod {name} shows the pull error."),
                ), name));
                continue;
            }
            if NOT_CREATED_REASONS.contains(&waiting.as_str()) {
                is_flagged = true;
                let message = if waiting_message.is_empty() {
                    String::new()
                } else {
                    format!(": {}", one_line(waiting_message, 300))
                };
                findings.push(with_component(Finding::fix(
                    "container-not-created",
                    format!("{name}: {kind} {container} could not be created ({waiting}){message}"),
                    format!("The message names what it lacks, often a Secret or ConfigMap key: kubectl -n {ns} describe pod {name} shows it."),
                ), name));
                continue;
            }
            if last_reason == "OOMKilled"
                && (ended_seconds.is_some_and(|seconds| seconds <= RECENT_OOM_SECONDS)
                    || restarts >= RESTARTS_WORTH_A_LOOK
                    || is_crashing)
            {
                let killed = ended_seconds
                    .map(|seconds| format!(", killed {} ago", span_words(seconds)))
                    .unwrap_or_default();
                findings.push(with_component(Finding::fix(
                    "container-oom-killed",
                    format!("{name}: OOMKilled, its memory limit is too low ({kind} {container}{killed}, restarted {times})"),
                    "Raise the container's memory limit in values.yaml for this component and run helm upgrade. For clickhouse, postgresql and valkey, also raise their own memory settings where they have them.",
                ), name));
                continue;
            }
            let is_recent = restarts >= 1
                && ended_seconds.is_some_and(|seconds| seconds <= RECENT_RESTART_SECONDS);
            if restarts >= RESTARTS_WORTH_A_LOOK || is_recent {
                let (details, line) = if is_recent {
                    crash_cause_of(&stopped, read_crash(name, container))
                } else {
                    (Vec::new(), String::new())
                };
                let last_stopped = match ended_seconds.filter(|_| is_recent) {
                    Some(seconds) => format!(
                        "; it last stopped {} ago{}",
                        span_words(seconds),
                        if how.is_empty() {
                            String::new()
                        } else {
                            format!(" with {how}")
                        }
                    ),
                    None => String::new(),
                };
                let says = if line.is_empty() {
                    String::new()
                } else {
                    format!(". Its log says: {line}")
                };
                findings.push(with_details(with_component(Finding::warn(
                    "container-restarting",
                    format!("{name}: {kind} {container} restarted {times} (last reason: {}){last_stopped}{says}", if last_reason.is_empty() { "unknown" } else { last_reason }),
                    format!("Check kubectl -n {ns} logs {name} -c {container} --previous and kubectl -n {ns} describe pod {name} for the termination cause."),
                ), name), details));
            }
        }
        let ready = condition_of(pod, "Ready");
        let not_ready_for =
            ready.and_then(|ready| seconds_since(text_at(ready, &["lastTransitionTime"]), now));
        if phase == "Running"
            && !is_flagged
            && ready.is_some_and(|ready| text_at(ready, &["status"]) == "False")
        {
            if let Some(seconds) =
                not_ready_for.filter(|seconds| *seconds > NOT_READY_AFTER_SECONDS)
            {
                let event = latest_event_of(
                    events,
                    "Pod",
                    name,
                    Some("Unhealthy"),
                    Some("Readiness probe"),
                );
                let probe = if !event.is_empty() {
                    event
                } else if can_list_events {
                    format!("no event says why: kubectl -n {ns} describe pod {name} shows its readiness probe")
                } else {
                    "its readiness probe's failures are in its events, which Kubernetes does not let you list".to_string()
                };
                findings.push(with_component(Finding::fix(
                    "pod-not-ready",
                    format!("{name} is Running but not Ready for {}: {probe}", span_words(seconds)),
                    format!("It gets no traffic until its readiness probe passes. Its log says why: kubectl -n {ns} logs {name}. OneUptime's pods are not ready while PostgreSQL, ClickHouse or Valkey cannot be reached."),
                ), name));
            }
        }
    }
    if !evicted.is_empty() {
        let count = evicted.len();
        let mut listed = evicted
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ");
        if count > 3 {
            listed.push_str(&format!("; and {} more", count - 3));
        }
        findings.push(with_component(Finding::warn(
            "pods-evicted",
            format!(
                "{count} {} evicted from {}: {listed}",
                if count == 1 { "pod was" } else { "pods were" },
                if count == 1 { "its node" } else { "their nodes" }
            ),
            format!("Kubernetes evicts pods when a node runs short of memory or disk: give OneUptime's components memory requests near what they use (resources.requests in values.yaml), or add nodes. Evicted pods stay listed until deleted: kubectl -n {ns} delete pod --field-selector=status.phase=Failed"),
        ), "pods"));
    }
    let mut seen: Vec<String> = Vec::new();
    for event in events {
        let key = format!("{}/{}", event.name, event.reason);
        if event.kind != "Pod"
            || !matches!(event.reason.as_str(), "FailedMount" | "FailedAttachVolume")
            || seen.contains(&key)
        {
            continue;
        }
        seen.push(key);
        let Some(ago) = seconds_since(&event.time, now).filter(|ago| *ago <= RECENT_MOUNT_SECONDS)
        else {
            continue;
        };
        let level = if waiting_pods.contains(&event.name) {
            Level::Fix
        } else {
            Level::Warn
        };
        findings.push(with_component(Finding::new(
            "volume-mount-failing",
            level,
            format!("{}: {} {} ago: {}", event.name, event.reason, span_words(ago), event.message),
            Some(format!("kubectl -n {ns} describe pod {} names the volume, and kubectl -n {ns} describe pvc its claim. A volume still attached to a node that went away, or a storage driver in trouble, are the usual causes.", event.name)),
        ), &event.name));
    }
    PodSignals { findings, nodes }
}

/// `nodeFindings`: the conditions of the nodes OneUptime's pods run on:
/// NotReady is to fix, memory, disk or process ID pressure worth a look.
fn node_findings(nodes: Option<&Value>, pod_nodes: &[String]) -> Vec<Finding> {
    let mut findings = Vec::new();
    for node in items_of(nodes) {
        let name = name_of(node);
        if !pod_nodes.iter().any(|known| known == name) {
            continue;
        }
        let condition = |kind: &str| {
            at(node, &["status", "conditions"])
                .and_then(Value::as_array)
                .and_then(|conditions| {
                    conditions
                        .iter()
                        .rev()
                        .find(|entry| text_at(entry, &["type"]) == kind)
                })
                .map(|entry| text_at(entry, &["status"]).to_string())
        };
        let component = format!("node/{name}");
        let ready = condition("Ready");
        if ready.as_deref() != Some("True") {
            findings.push(with_component(Finding::fix(
                "node-not-ready",
                format!("Node {name}, which runs OneUptime's pods, is NotReady (Ready={})", ready.as_deref().filter(|status| !status.is_empty()).unwrap_or("missing")),
                format!("kubectl describe node {name} says why: its kubelet stopped, its network, or its own memory or disk. Its pods are moved after about five minutes; until then they cannot be reached."),
            ), &component));
        }
        if condition("MemoryPressure").as_deref() == Some("True") {
            findings.push(with_component(Finding::warn(
                "node-memory-pressure",
                format!("Node {name}, which runs OneUptime's pods, has MemoryPressure: it evicts pods to free memory"),
                "Give OneUptime's components memory requests near what they use (resources.requests in values.yaml), move the databases to nodes of their own, or add nodes.",
            ), &component));
        }
        if condition("DiskPressure").as_deref() == Some("True") {
            findings.push(with_component(Finding::warn(
                "node-disk-pressure",
                format!("Node {name}, which runs OneUptime's pods, has DiskPressure: it evicts pods and removes images to free its disk"),
                format!("Free space on the node's own disk (images, container logs, emptyDir volumes: kubectl describe node {name}), or give it a larger one. Volumes of PersistentVolumeClaims are not on it."),
            ), &component));
        }
        if condition("PIDPressure").as_deref() == Some("True") {
            findings.push(with_component(Finding::warn(
                "node-pid-pressure",
                format!("Node {name}, which runs OneUptime's pods, has PIDPressure: it is short of process IDs"),
                format!("kubectl describe node {name}; find the pod that starts processes without end, or raise the node's pid limit."),
            ), &component));
        }
    }
    findings
}

/// `chartVersionOf`: the chart version of an image tag, as the chart tags
/// its images, else a placeholder.
fn chart_version_of(image: &str) -> String {
    let last = image.rsplit('/').next().unwrap_or_default();
    let last = last.split('@').next().unwrap_or_default();
    let tag = last.rfind(':').map_or("", |colon| &last[colon + 1..]);
    let tag = tag.strip_prefix("enterprise-").unwrap_or(tag);
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    let parts: Vec<&str> = tag.split('.').collect();
    if parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        tag.to_string()
    } else {
        "<chart version>".to_string()
    }
}

/// What the migrate Job is checked with.
struct MigrateGiven<'a> {
    now: DateTime<Utc>,
    namespace: &'a str,
    release: &'a str,
    kubectl: &'a str,
    context: Option<&'a str>,
}

impl MigrateGiven<'_> {
    fn on_context(&self) -> String {
        self.context
            .map(|context| format!(" --kube-context {context}"))
            .unwrap_or_default()
    }

    /// `majorStepsWords`.
    fn major_steps_words(&self, steps: &str) -> String {
        format!(
            "Upgrade one major version at a time{}, with the latest chart of each in turn: helm upgrade {} oneuptime/oneuptime -n {} --version <chart version> --reset-then-reuse-values{}, and let its migrate Job finish before the next. Under Argo CD, set the chart version and sync, one major version at a time. To skip one anyway, with a backup you have checked, set migrate.allowMajorSkip: true for that upgrade.",
            if steps.is_empty() {
                String::new()
            } else {
                format!(" ({steps})")
            },
            self.release,
            self.namespace,
            self.on_context()
        )
    }
}

/// `MAJOR_SKIP_STEPS`: the major versions the refusal says to take in turn,
/// `v16 -> v17 -> v18`.
fn major_steps_of(refusal: &str) -> String {
    let is_version = |part: &&str| {
        part.strip_prefix('v')
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
    };
    refusal
        .match_indices(MAJOR_SKIP_STEPS_WORDS)
        .find_map(|(start, _)| {
            let rest = &refusal[start + MAJOR_SKIP_STEPS_WORDS.len()..];
            let steps = &rest[..rest.find(')')?];
            let parts: Vec<&str> = steps.split(" -> ").collect();
            (parts.len() >= 2 && parts.iter().all(is_version)).then(|| steps.to_string())
        })
        .unwrap_or_default()
}

/// `migrateJobFindings`: the migrate Job of the last upgrade: failed, done,
/// slow, trying again or running. `read_log` reads the end of its log.
fn migrate_job_findings(
    jobs: Option<&Value>,
    given: &MigrateGiven<'_>,
    read_log: &mut dyn FnMut(&str) -> Vec<String>,
) -> Vec<Finding> {
    let mut jobs: Vec<&Value> = items_of(jobs).iter().collect();
    jobs.sort_by(|a, b| {
        text_at(b, &["metadata", "creationTimestamp"])
            .cmp(text_at(a, &["metadata", "creationTimestamp"]))
    });
    let Some(job) = jobs.first() else {
        return vec![Finding::note(
            "migrate-job-none",
            "No migrate Job: Kubernetes deletes it a day after it finishes (migrate.ttlSecondsAfterFinished).",
        )];
    };
    let name = name_of(job);
    let failed = count_of(at(job, &["status", "failed"]));
    let tries = if failed == 1 {
        "once".to_string()
    } else {
        format!("{failed} times")
    };
    let ran = seconds_since(text_at(job, &["status", "startTime"]), given.now);
    let conditions: Vec<&Value> = at(job, &["status", "conditions"])
        .and_then(Value::as_array)
        .map(|conditions| {
            conditions
                .iter()
                .filter(|condition| text_at(condition, &["status"]) == "True")
                .collect()
        })
        .unwrap_or_default();
    let condition_of_type = |kind: &str| {
        conditions
            .iter()
            .find(|condition| text_at(condition, &["type"]) == kind)
            .copied()
    };
    let image = at(job, &["spec", "template", "spec", "containers"])
        .and_then(Value::as_array)
        .and_then(|containers| containers.first())
        .map(|container| text_at(container, &["image"]))
        .unwrap_or_default();
    let rerun = format!(
        "{} -n {} delete job {name}, then helm upgrade {} oneuptime/oneuptime -n {} --version {} --reset-then-reuse-values{}. Under Argo CD, delete the Job and sync.",
        given.kubectl,
        given.namespace,
        given.release,
        given.namespace,
        chart_version_of(image),
        given.on_context()
    );
    let failure = condition_of_type("Failed").or_else(|| condition_of_type("FailureTarget"));
    let is_complete = failure.is_none() && condition_of_type("Complete").is_some();
    let lines: Vec<String> = if is_complete {
        Vec::new()
    } else {
        read_log(name)
            .into_iter()
            .filter(|line| !line.trim().is_empty())
            .collect()
    };
    let errors: Vec<&String> = lines
        .iter()
        .filter(|line| has_error_words(line) && !is_stack_frame(line))
        .collect();
    let log_line = errors
        .last()
        .map(|line| one_line(line, 300))
        .unwrap_or_default();
    let last_line = lines
        .last()
        .map(|line| one_line(line, 300))
        .unwrap_or_default();
    let refusal = lines
        .iter()
        .rev()
        .find(|line| line.contains(MAJOR_SKIP_REFUSAL_WORDS));
    let major_steps = refusal
        .map(|refusal| major_steps_of(refusal))
        .unwrap_or_default();
    let says = |line: &str| {
        if line.is_empty() {
            String::new()
        } else {
            format!(". Its log says: {line}")
        }
    };
    let component = format!("job/{name}");
    if let Some(failure) = failure {
        let reason = text_at(failure, &["reason"]);
        let hook = text_at(job, &["metadata", "annotations", "helm.sh/hook"]);
        let stopped = if hook.is_empty() {
            "so the upgrade stopped: the new release's pods wait for its migrations while the old ones keep serving".to_string()
        } else {
            format!("so helm stopped the upgrade at its migrations (a {hook} hook, migrate.hook: true), before the new release's pods rolled out")
        };
        let fix = if reason == "DeadlineExceeded" {
            "It ran longer than migrate.activeDeadlineSeconds lets it: raise that, or take it out of your values."
        } else {
            "Fix what the error names: its log says it, and OneUptime Health > Migrations keeps it once Kubernetes deletes the Job, unless the Job could not reach PostgreSQL."
        };
        let reason_words = if reason.is_empty() {
            String::new()
        } else {
            format!(" ({reason})")
        };
        return vec![with_component(
            Finding::fix(
                "migrate-job-failed",
                format!(
                    "The migrate Job {name} failed{reason_words}, {stopped}{}",
                    says(&log_line)
                ),
                if refusal.is_some() {
                    format!("It refused the upgrade before it migrated anything, as it skips a major version, and refuses it again each time it runs. {}", given.major_steps_words(&major_steps))
                } else {
                    format!(
                        "{fix} Then run the migrate Job again (restarting pods does not): {rerun}"
                    )
                },
            ),
            &component,
        )];
    }
    if is_complete {
        let done = seconds_since(text_at(job, &["status", "completionTime"]), given.now)
            .map(|seconds| format!(" {} ago", span_words(seconds)))
            .unwrap_or_default();
        return vec![Finding::ok(
            "migrate-job-complete",
            format!("The migrate Job {name} applied its release's migrations{done}."),
        )];
    }
    if let Some(ran) = ran.filter(|ran| *ran > MIGRATE_SLOW_AFTER_SECONDS) {
        return vec![with_component(
            Finding::warn(
                "migrate-job-slow",
                format!(
                    "The migrate Job {name} has run for {}{}: until it is done, the new release's pods wait for its migrations while the old ones keep serving{}",
                    span_words(ran),
                    if failed > 0 {
                        format!(", and its pods failed {tries}")
                    } else {
                        String::new()
                    },
                    if last_line.is_empty() {
                        String::new()
                    } else {
                        format!(". The last line of its log: {last_line}")
                    }
                ),
                format!("Follow it: {} -n {} logs -f job/{name}. A data migration of a large table can take this long; a log that has not moved for a while points at a lock or at a database that does not answer.", given.kubectl, given.namespace),
            ),
            &component,
        )];
    }
    if failed > 0 {
        return vec![with_component(
            Finding::warn(
                "migrate-job-retrying",
                format!(
                    "The migrate Job {name} is trying its migrations again: its pods failed {tries}{}",
                    says(&log_line)
                ),
                if refusal.is_some() {
                    format!("It refuses the upgrade before it migrates anything, as it skips a major version, and each of its tries, up to migrate.backoffLimit, refuses it again. {}", given.major_steps_words(&major_steps))
                } else {
                    format!("Each try runs the migrations that are left, up to migrate.backoffLimit tries. An error that comes back the same way each time will not go away by itself: fix what it names, then run the migrate Job again: {rerun}")
                },
            ),
            &component,
        )];
    }
    vec![Finding::note(
        "migrate-job-running",
        match ran {
            None => format!("The migrate Job {name} is running: the new release's pods wait for its migrations."),
            Some(ran) => format!("The migrate Job {name} has run for {}: the new release's pods wait for its migrations.", span_words(ran)),
        },
    )]
}

/// `claimFindings`: the PersistentVolumeClaims that never bound, and why:
/// a claim that names no class waits for a default the cluster may not have.
fn claim_findings(
    claims: Option<&Value>,
    classes: Option<&Value>,
    events: &[Event],
    namespace: &str,
    kubectl: &str,
) -> Vec<Finding> {
    let ns = namespace;
    // `defaultClassWords`: why a claim with no class waits, and the fix;
    // none when the cluster has a default class, or its classes were not read.
    let default_class_words = classes.and_then(|classes| {
        let mut names = Vec::new();
        for entry in items_of(Some(classes)) {
            let annotation = |key: &str| text_at(entry, &["metadata", "annotations", key]) == "true";
            if annotation("storageclass.kubernetes.io/is-default-class")
                || annotation("storageclass.beta.kubernetes.io/is-default-class")
            {
                return None;
            }
            names.push(name_of(entry).to_string());
        }
        if names.is_empty() {
            return Some((
                "and the cluster has none, so nothing makes a volume for it".to_string(),
                "Install a storage provisioner that makes a default StorageClass (your platform's CSI driver; on a single node, local-path-provisioner): Kubernetes gives that class to the claims that wait, and they bind. Or make a PersistentVolume with no class for each claim yourself.".to_string(),
            ));
        }
        let pick = if names.len() == 1 {
            names[0].clone()
        } else {
            "<name>".to_string()
        };
        Some((
            format!("so it waits for the cluster's default one, and none of the cluster's classes ({}) is the default", names.join(", ")),
            format!("Make one the default, and Kubernetes gives it to the claims that wait: {kubectl} patch storageclass {pick} -p '{{\"metadata\":{{\"annotations\":{{\"storageclass.kubernetes.io/is-default-class\":\"true\"}}}}}}'. Or set global.storageClass: {pick} in values.yaml and install again: a claim keeps the class it was made with, so after helm uninstall delete the claims that are Pending."),
        ))
    });
    let mut findings = Vec::new();
    for claim in items_of(claims) {
        if text_at(claim, &["status", "phase"]) != "Pending" {
            continue;
        }
        let name = name_of(claim);
        let has_class = claim
            .get("spec")
            .and_then(Value::as_object)
            .is_some_and(|spec| spec.contains_key("storageClassName"));
        if let Some((why, fix)) = default_class_words.as_ref().filter(|_| !has_class) {
            findings.push(with_component(
                Finding::fix(
                    "volume-claim-no-default-class",
                    format!("PersistentVolumeClaim {name} is Pending, and so is the pod that mounts it: it names no StorageClass, {why}"),
                    fix.clone(),
                ),
                "storage",
            ));
            continue;
        }
        let event = latest_event_of(events, "PersistentVolumeClaim", name, None, None);
        findings.push(with_component(Finding::fix(
            "volume-claim-pending",
            format!("PersistentVolumeClaim {name} is Pending{}", if event.is_empty() { String::new() } else { format!(": {event}") }),
            format!("kubectl -n {ns} describe pvc {name} says why: often no default StorageClass (set global.storageClass in values.yaml), a provisioner that failed, or no volume in the zone of the pod's node. The pod that mounts it cannot start until it binds."),
        ), "storage"));
    }
    findings
}

/// `autoscalingFindings`: HorizontalPodAutoscalers at their maximum.
fn autoscaling_findings(hpas: Option<&Value>) -> Vec<Finding> {
    let maxed: Vec<String> = items_of(hpas)
        .iter()
        .filter(|hpa| {
            let current = count_of(at(hpa, &["status", "currentReplicas"]));
            let most = count_of(at(hpa, &["spec", "maxReplicas"]));
            current > 0 && current == most
        })
        .map(|hpa| {
            let most = at(hpa, &["spec", "maxReplicas"])
                .map(shown)
                .unwrap_or_default();
            format!("{} ({most} of {most})", name_of(hpa))
        })
        .collect();
    if maxed.is_empty() {
        return Vec::new();
    }
    vec![with_component(
        Finding::warn(
            "autoscaling-at-max",
            format!(
                "HorizontalPodAutoscalers pinned at maxReplicas, which cannot scale further: {}",
                maxed.join(", ")
            ),
            "Raise maxReplicas in values.yaml for the affected component, or find out why load stays at the cap.",
        ),
        "autoscaling",
    )]
}

/// `chartFindingsOf`: what the chart found in the values when it last
/// rendered them, from its ConfigMap's `findings.txt`: `level|id|message|fix`.
pub fn chart_findings_of(text: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    for line in text.split('\n') {
        let parts: Vec<&str> = line.split('|').collect();
        let level = match parts.first().copied() {
            Some("fix") => Level::Fix,
            Some("warn") => Level::Warn,
            _ => continue,
        };
        let chart_id = parts.get(1).copied().unwrap_or_default();
        let id = if chart_id.is_empty() {
            "chart-configuration".to_string()
        } else {
            format!("chart-configuration-{chart_id}")
        };
        let fix = parts
            .get(3..)
            .map(|rest| rest.join("|"))
            .unwrap_or_default();
        findings.push(with_component(
            Finding::new(
                &id,
                level,
                parts.get(2).copied().unwrap_or_default(),
                Some(if fix.is_empty() {
                    "Change it in your Helm values and run helm upgrade.".to_string()
                } else {
                    fix
                }),
            ),
            "Helm chart",
        ));
    }
    if findings.is_empty() {
        findings.push(Finding::ok(
            "chart-configuration-ok",
            "The chart found nothing wrong with your values when it last rendered them.",
        ));
    }
    findings
}

/// How the address answered this computer: its status, or the Node code
/// and message of why it did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressAnswer {
    /// It answered with this status.
    Status(u16),
    /// It did not: the Node code (`ENOTFOUND`, `CERT_HAS_EXPIRED`) and the message.
    Failed {
        /// The code.
        code: String,
        /// The message.
        message: String,
    },
}

/// `defaultRequest`: a GET of `url` from this computer, trusting what Node
/// trusts (this process's roots, `NODE_EXTRA_CA_CERTS`'s among them), with
/// no redirect followed and no proxy, as Node's `http` and `https` send it.
pub async fn request_from_here(url: &str) -> AddressAnswer {
    let failed = |code: &str, message: String| AddressAnswer::Failed {
        code: code.to_string(),
        message,
    };
    let tls = match ou_http_kit::node_tls_config(ou_http_kit::CertificateCheck::Required) {
        Ok(tls) => tls,
        Err(message) => return failed("ERROR", message),
    };
    let client = match reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(ADDRESS_TIMEOUT)
        .build()
    {
        Ok(client) => client,
        Err(error) => return failed("ERROR", error.to_string()),
    };
    match client.get(url).send().await {
        Ok(response) => AddressAnswer::Status(response.status().as_u16()),
        Err(error) if error.is_timeout() => failed("ETIMEDOUT", "ETIMEDOUT".to_string()),
        Err(error) => {
            if let Some(problem) = ou_http_kit::certificate_problem(&error) {
                return failed(problem.code(), problem.to_string());
            }
            if let Some(mismatch) = ou_http_kit::certificate_name_mismatch(&error) {
                return failed(ou_http_kit::NameMismatch::CODE, mismatch.to_string());
            }
            let code = crate::http::code_of(&error);
            let mut message = error.to_string();
            let mut source = std::error::Error::source(&error);
            while let Some(cause) = source {
                message = cause.to_string();
                source = cause.source();
            }
            failed(&code, message)
        }
    }
}

/// `CERTIFICATE_ERRORS`: a code of a certificate this computer refused.
fn is_certificate_code(code: &str) -> bool {
    [
        "CERT",
        "SELF_SIGNED",
        "UNABLE_TO_VERIFY",
        "UNABLE_TO_GET_ISSUER",
        "ALTNAME",
        "ERR_TLS",
    ]
    .iter()
    .any(|words| code.contains(words))
}

/// `addressFromHereFindings`: whether the address people open reaches this
/// OneUptime from this computer: asked with the proof the server gave, it
/// answers 200 only as this installation.
pub fn address_from_here_findings(
    base: &str,
    host: &str,
    proof: Option<&str>,
    answer: &AddressAnswer,
) -> Vec<Finding> {
    let dns_fix = "If people elsewhere can open it, this computer's DNS differs. If not, create a DNS record for the host that points at the external address of the load balancer or ingress people reach OneUptime through.";
    let reach_fix = format!("Check that the load balancer or ingress for {host} accepts connections on its port from the internet, and that nothing between blocks it.");
    let (code, message) = match answer {
        AddressAnswer::Status(status) => {
            if proof.is_none() {
                return vec![Finding::ok(
                    "address-answers-from-here",
                    format!(
                        "From this computer, {base} answers (HTTP {status}){}.",
                        if base.starts_with("https:") {
                            ", with a certificate this computer trusts"
                        } else {
                            ""
                        }
                    ),
                )];
            }
            if *status == 200 {
                return vec![Finding::ok(
                    "address-reaches-from-here",
                    format!("From this computer, {base} reaches this OneUptime."),
                )];
            }
            return vec![with_component(Finding::fix(
                "address-not-this-oneuptime-from-here",
                format!("From this computer, {base} answers (HTTP {status}), but not as this OneUptime, so people who open it do not reach this installation."),
                format!("Point {host} at the external address of the load balancer or ingress people reach this OneUptime through, and check that it passes every request for {host} on to OneUptime."),
            ), "Address")];
        }
        AddressAnswer::Failed { code, message } => (code.as_str(), message.as_str()),
    };
    let entry = match code {
        "ENOTFOUND" | "EAI_AGAIN" => with_component(
            Finding::warn(
                "host-does-not-resolve-from-here",
                format!("From this computer, {host} does not resolve."),
                dns_fix,
            ),
            "Address",
        ),
        "ECONNREFUSED" => with_component(
            Finding::warn(
                "address-refused-from-here",
                format!("From this computer, nothing answers at {base} (connection refused)."),
                reach_fix,
            ),
            "Address",
        ),
        "ETIMEDOUT" => with_component(
            Finding::warn(
                "address-timed-out-from-here",
                format!(
                    "From this computer, {base} did not answer within {} seconds.",
                    ADDRESS_TIMEOUT.as_secs()
                ),
                reach_fix,
            ),
            "Address",
        ),
        code if is_certificate_code(code) => with_component(
            Finding::fix(
                "certificate-refused-from-here",
                format!("From this computer, the certificate of {base} is refused ({}), so browsers here warn about it.", one_line(message, 200)),
                "With cert-manager, kubectl describe certificate -A shows why it was not issued or renewed. With ssl.provision, the worker and app pod logs say why: look for CoreSSL.",
            ),
            "HTTPS",
        ),
        _ => with_component(
            Finding::warn(
                "address-unreachable-from-here",
                format!(
                    "From this computer, {base} could not be opened ({}).",
                    one_line(message, 200)
                ),
                reach_fix,
            ),
            "Address",
        ),
    };
    vec![entry]
}

/// `^[0-9a-f]{32}\.[0-9a-f]{64}$`: the proof the server gave that it is
/// this installation.
fn is_address_proof(value: &str) -> bool {
    let is_hex = |part: &str, length: usize| {
        part.len() == length
            && part
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    value
        .split_once('.')
        .is_some_and(|(left, right)| is_hex(left, 32) && is_hex(right, 64))
}

/// A log line that reports an error, and the key it sorts by.
struct LoggedError {
    key: String,
    text: String,
    who: String,
}

/// `logErrorsOf`: the errors in a log read with `--timestamps`: how many,
/// and the last `most`, each with the time kubectl put before it, unless it
/// carries its own.
fn log_errors_of(log: &str, most: usize, who: &str) -> (usize, Vec<LoggedError>) {
    let mut errors = Vec::new();
    for raw in log.split('\n') {
        let (time, text) = raw.split_once(' ').unwrap_or(("", raw));
        if text.trim().is_empty() || is_stack_frame(text) {
            continue;
        }
        let mut text = text.to_string();
        if text.starts_with('{') {
            if let Ok(Value::Object(line)) = serde_json::from_str::<Value>(&text) {
                if let Some(message) = line.get("message").and_then(Value::as_str) {
                    let level = line
                        .get("level")
                        .filter(|level| is_truthy(Some(level)))
                        .map(|level| format!("{} ", shown(level)))
                        .unwrap_or_default();
                    let reference = line
                        .get("reference")
                        .filter(|reference| is_truthy(Some(reference)))
                        .map(|reference| format!("[ref {}] ", shown(reference)))
                        .unwrap_or_default();
                    text = format!("{level}{reference}{message}");
                }
            }
        }
        if !has_error_words(&text) {
            continue;
        }
        let time_chars: Vec<char> = time.chars().collect();
        let fraction: String = if time_chars.get(19) == Some(&'.') {
            time_chars[20..]
                .iter()
                .take_while(|c| c.is_ascii_digit())
                .collect()
        } else {
            String::new()
        };
        let key = format!(
            "{}.{}",
            head(time, 19),
            head(&format!("{fraction}000000000"), 9)
        );
        let mut text = one_line(&text, 300);
        if !is_dated_line(&text) {
            text = if time_chars.get(10) == Some(&'T') {
                format!(
                    "{} {} UTC  {text}",
                    head(time, 10),
                    time_chars.iter().skip(11).take(8).collect::<String>()
                )
            } else {
                format!("{time}  {text}")
            };
        }
        errors.push(LoggedError {
            key,
            text,
            who: who.to_string(),
        });
    }
    let count = errors.len();
    let last = errors.split_off(count.saturating_sub(most));
    (count, last)
}

/// One log `--logs` reads.
struct LogRead {
    container: String,
    who: String,
    previous: bool,
}

/// `logReadsOf`: the logs `--logs` reads of a pod: each container that ran
/// (init containers too), and the run a restart replaced, whose log says
/// why it stopped; not a container that waits to start and never ran.
fn log_reads_of(pod: &Value) -> Vec<LogRead> {
    let name = name_of(pod);
    let mut reads = Vec::new();
    let mut reads_of = |entry: &Value, who: String| {
        let restarts = count_of(entry.get("restartCount"));
        let waiting = is_truthy(at(entry, &["state", "waiting"]));
        let container = text_at(entry, &["name"]).to_string();
        if !waiting || restarts != 0 {
            reads.push(LogRead {
                container: container.clone(),
                who: who.clone(),
                previous: false,
            });
        }
        if !waiting && restarts != 0 {
            reads.push(LogRead {
                container,
                who: format!("{who} (previous)"),
                previous: true,
            });
        }
    };
    let statuses = |key: &str| {
        at(pod, &["status", key])
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    };
    for entry in statuses("initContainerStatuses") {
        reads_of(entry, format!("{name}/{}", text_at(entry, &["name"])));
    }
    for (index, entry) in statuses("containerStatuses").iter().enumerate() {
        let who = if index == 0 {
            name.to_string()
        } else {
            format!("{name}/{}", text_at(entry, &["name"]))
        };
        reads_of(entry, who);
    }
    reads
}

/// What a run found: each finding, and whether it is a check that could
/// not run (the report's `skipped`).
#[derive(Debug, Default)]
struct Found {
    findings: Vec<Finding>,
    skipped: Vec<bool>,
}

impl Found {
    fn add(&mut self, list: impl IntoIterator<Item = Finding>) {
        for entry in list {
            self.findings.push(entry);
            self.skipped.push(false);
        }
    }

    fn skip(&mut self, entry: Finding) {
        self.findings.push(entry);
        self.skipped.push(true);
    }

    fn has(&self, id: &str) -> bool {
        self.findings
            .iter()
            .any(|entry| entry.id.as_deref() == Some(id))
    }

    fn of_level(&self, level: Level) -> impl Iterator<Item = &Finding> {
        self.findings
            .iter()
            .filter(move |entry| entry.level == level)
    }

    /// The exit code: 1 when something is to fix, 2 when a check could not
    /// run, its own or one of OneUptime's (#13101), else 0.
    fn code(&self) -> i32 {
        if self.of_level(Level::Fix).next().is_some() {
            1
        } else if self.skipped.iter().any(|skipped| *skipped)
            || self.findings.iter().any(|entry| entry.unchecked_count > 0)
        {
            2
        } else {
            0
        }
    }
}

/// Where the run looked, as far as it knows.
#[derive(Debug, Default, Clone)]
struct Place {
    context: Option<String>,
    namespace: Option<String>,
    release: Option<String>,
    host: Option<String>,
}

/// How a run prints its end.
struct Printer<'a, 'c> {
    console: &'a mut Console<'c>,
    json: bool,
    quiet: bool,
    now: DateTime<Utc>,
}

impl Printer<'_, '_> {
    /// `ended`: the report with --json, what needs attention with --quiet;
    /// else nothing more than what was printed.
    fn ended(
        &mut self,
        place: &Place,
        found: &Found,
        answer: Option<&Value>,
        summary: &str,
        code: i32,
    ) -> i32 {
        if self.json {
            let version = answer
                .and_then(|answer| at(answer, &["version", "current"]))
                .and_then(Value::as_str)
                .filter(|current| !current.is_empty())
                .map(str::to_string);
            let own_skipped = found
                .findings
                .iter()
                .zip(&found.skipped)
                .filter(|(_, skipped)| **skipped)
                .map(|(entry, _)| Skipped {
                    id: report_id_of(entry.id.as_deref().unwrap_or_default()),
                    source: "host",
                    component: entry.component.clone().filter(|c| !c.is_empty()),
                    title: entry.message.clone(),
                    fix: entry.fix.clone(),
                });
            let report = Report {
                schema_version: 1,
                tool: "oneuptime-doctor",
                tool_version: Some(env!("CARGO_PKG_VERSION").to_string()),
                version,
                checked_at: self.now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
                target: Target {
                    kind: "kubernetes",
                    context: place.context.clone(),
                    namespace: place.namespace.clone(),
                    release: place.release.clone(),
                    folder: None,
                    host: place.host.clone(),
                },
                findings: found
                    .findings
                    .iter()
                    .zip(&found.skipped)
                    .filter(|(entry, skipped)| !**skipped && entry.unchecked_count == 0)
                    .map(|(entry, _)| report_finding_of(entry))
                    .collect(),
                skipped: skipped_of(answer).into_iter().chain(own_skipped).collect(),
                summary: summary.to_string(),
                exit_code: code,
            };
            self.console.say(&report.to_json());
        } else if self.quiet {
            let lines = quiet_lines_of(&found.findings, summary);
            if !lines.is_empty() {
                self.console.say(&lines.join("\n"));
            }
        }
        code
    }

    /// `stop`: a run that stops before it checks anything, on this finding.
    fn stop(&mut self, place: &Place, entry: Finding, skipped: bool) -> i32 {
        if !self.json && !self.quiet {
            self.console.say(&entry.text());
            self.console.say("");
            self.console.say(NOTHING_CHECKED);
        }
        let mut found = Found::default();
        if skipped {
            found.skip(entry);
        } else {
            found.add([entry]);
        }
        self.ended(place, &found, None, NOTHING_CHECKED, 2)
    }
}

/// `^(localhost|127\.0\.0\.1|\[::1\])(:[0-9]+)?$`: a HOST only the pod reaches.
fn is_loopback_host(host: &str) -> bool {
    ["localhost", "127.0.0.1", "[::1]"].iter().any(|name| {
        host.strip_prefix(name).is_some_and(|rest| {
            rest.is_empty()
                || rest.strip_prefix(':').is_some_and(|port| {
                    !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
                })
        })
    })
}

/// `context ".*" does not exist`.
fn names_missing_context(why: &str) -> bool {
    why.find("context \"")
        .is_some_and(|at| why[at + 9..].contains("\" does not exist"))
}

/// Whether Kubernetes lets this kubeconfig do something: yes, no or unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CanI {
    Yes,
    No,
    Unknown,
}

/// kubectl, with the context and the namespace the run uses, and how long
/// a call may take.
struct Kubectl<'a> {
    runner: &'a dyn Runner,
    context: Option<String>,
    namespace: String,
    /// A call's limit: [`KUBECTL_TIMEOUT`].
    limit: Duration,
    /// The limit of a command in the app pod: [`EXEC_TIMEOUT`].
    exec_limit: Duration,
}

impl Kubectl<'_> {
    /// kubectl as it is, with no context.
    fn bare(&self, args: &[&str]) -> Finished {
        self.runner
            .run(&Command::new("kubectl", args.iter().copied()).timeout(self.limit))
    }

    /// `kube`: with the context.
    fn kube(&self, args: &[&str]) -> Finished {
        self.kube_within(args, self.limit)
    }

    /// `kube`, given at most `limit`.
    fn kube_within(&self, args: &[&str], limit: Duration) -> Finished {
        let mut full: Vec<String> = Vec::new();
        if let Some(context) = &self.context {
            full.push("--context".to_string());
            full.push(context.clone());
        }
        full.extend(args.iter().map(|arg| (*arg).to_string()));
        self.runner
            .run(&Command::new("kubectl", full).timeout(limit))
    }

    /// `kc`: with the context, in the namespace.
    fn kc(&self, args: &[&str]) -> Finished {
        self.kc_within(args, self.limit)
    }

    /// `kc` of a command run in a pod (`kubectl exec`), given at most the
    /// exec limit.
    fn kc_exec(&self, args: &[&str]) -> Finished {
        self.kc_within(args, self.exec_limit)
    }

    fn kc_within(&self, args: &[&str], limit: Duration) -> Finished {
        let mut full: Vec<&str> = vec!["-n", &self.namespace];
        full.extend_from_slice(args);
        self.kube_within(&full, limit)
    }

    /// `canI`.
    fn can_i(&self, args: &[&str]) -> CanI {
        let mut full = vec!["auth", "can-i"];
        full.extend_from_slice(args);
        full.extend_from_slice(&["-n", &self.namespace]);
        let answer = self.kube(&full);
        let said = answer.stdout.trim();
        if said.starts_with("yes") {
            CanI::Yes
        } else if said.starts_with("no") {
            CanI::No
        } else {
            CanI::Unknown
        }
    }
}

/// The words of a refusal of Kubernetes' (`refusedFinding`).
struct Refusal<'a> {
    id: &'a str,
    what: &'a str,
    asked: &'a str,
    checks: &'a str,
}

const EXEC_REFUSAL: Refusal<'static> = Refusal {
    id: "access-exec-refused",
    what: "exec into pods",
    asked: "create pods --subresource=exec",
    checks: EXEC_CHECKS,
};
const LOGS_REFUSAL: Refusal<'static> = Refusal {
    id: "access-logs-refused",
    what: "read pod logs",
    asked: "get pods --subresource=log",
    checks: LOGS_CHECKS,
};
const EVENTS_REFUSAL: Refusal<'static> = Refusal {
    id: "access-events-refused",
    what: "list events",
    asked: "list events",
    checks: EVENTS_CHECKS,
};
const VOLUMES_REFUSAL: Refusal<'static> = Refusal {
    id: "access-volumes-refused",
    what: "list PersistentVolumeClaims",
    asked: "list persistentvolumeclaims",
    checks: PVCS_CHECKS,
};
const JOBS_REFUSAL: Refusal<'static> = Refusal {
    id: "access-jobs-refused",
    what: "list Jobs",
    asked: "list jobs.batch",
    checks: "whether the migrate Job of an upgrade failed or runs on",
};
const AUTOSCALERS_REFUSAL: Refusal<'static> = Refusal {
    id: "access-autoscalers-refused",
    what: "list HorizontalPodAutoscalers",
    asked: "list horizontalpodautoscalers.autoscaling",
    checks: "the HorizontalPodAutoscalers",
};
const SERVICES_REFUSAL: Refusal<'static> = Refusal {
    id: "access-services-refused",
    what: "get Services",
    asked: "get services",
    checks: "the gateway Service's OTLP over gRPC port",
};

/// `refusedFinding`.
fn refused_finding(
    refusal: &Refusal<'_>,
    namespace: &str,
    kubectl_words: &str,
    why: Option<&str>,
) -> Finding {
    skipped_finding(
        refusal.id,
        "access",
        format!(
            "Kubernetes does not let you {} in namespace {namespace}{}, so these were not checked: {}",
            refusal.what,
            why.map(|why| format!(" ({why})")).unwrap_or_default(),
            refusal.checks
        ),
        format!(
            "Ask your cluster's admin to let you {} in {namespace} (the Role in the chart's docs/troubleshooting.md gives all the doctor needs), then run {DOCTOR_COMMAND} again. To see what you may do: {kubectl_words} auth can-i {} -n {namespace}",
            refusal.what, refusal.asked
        ),
    )
}

/// `refusedOnce`: a check that meets a refusal it was not warned of says so
/// once.
fn refused_once(
    found: &mut Found,
    refusal: &Refusal<'_>,
    namespace: &str,
    kubectl_words: &str,
    result: &Finished,
) {
    if !found.has(refusal.id) {
        found.skip(refused_finding(
            refusal,
            namespace,
            kubectl_words,
            Some(&why_of(result)),
        ));
    }
}

/// The skipped finding of a read that failed for another reason than a refusal.
fn unread(id: &str, component: &str, what: String) -> Finding {
    skipped_finding(
        id,
        component,
        what,
        format!("Run {DOCTOR_COMMAND} again. If it fails the same way, kubectl's error says what stopped it."),
    )
}

/// Where the gateway Service publishes OTLP over gRPC
/// (`kubernetesOtlpGrpcServiceOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtlpGrpcService {
    /// The Service's `otlp-grpc` port.
    pub port: u16,
    /// Its first LoadBalancer IP or hostname, or external IP, when it has one.
    pub external_address: Option<String>,
}

/// `kubernetesOtlpGrpcServiceOf`: where a `<release>-nginx` Service object
/// publishes OTLP over gRPC; `None` when it has no `otlp-grpc` port
/// (`nginx.ports.otlpGrpc: null`) or the port is no port number.
pub fn otlp_grpc_service_of(service: Option<&Value>) -> Option<OtlpGrpcService> {
    let service = service?;
    let spec = service.get("spec").filter(|spec| spec.is_object())?;
    let entry = spec
        .get("ports")
        .and_then(Value::as_array)?
        .iter()
        .find(|item| item.get("name").and_then(Value::as_str) == Some(OTLP_GRPC_PORT_NAME))?;
    let port_text = match entry.get("port") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.trim().to_string(),
        Some(other) => other.to_string(),
    };
    if port_text.is_empty()
        || port_text.len() > 5
        || !port_text.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let port = port_text.parse::<u16>().ok().filter(|port| *port != 0)?;
    let mut candidates: Vec<String> = Vec::new();
    for item in at(service, &["status", "loadBalancer", "ingress"])
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        for key in ["ip", "hostname"] {
            if let Some(text) = item.get(key).and_then(Value::as_str).map(str::trim) {
                if !text.is_empty() {
                    candidates.push(text.to_string());
                }
            }
        }
    }
    for ip in spec
        .get("externalIPs")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        if let Some(text) = ip.as_str().map(str::trim).filter(|text| !text.is_empty()) {
            candidates.push(text.to_string());
        }
    }
    Some(OtlpGrpcService {
        port,
        external_address: candidates
            .into_iter()
            .find(|candidate| is_external_host(candidate)),
    })
}

/// `^([0-9A-Fa-f:]+|[A-Za-z0-9.-]+)$`: an address the doctor asks from here.
fn is_external_host(text: &str) -> bool {
    !text.is_empty()
        && (text
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b':')
            || text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-'))
}

/// How the gateway takes OTLP over gRPC (`kubernetesOtlpGrpcEnvOf`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GatewayEnv {
    /// `NGINX_PROXY_PROTOCOL=true`: a connection opens with the PROXY protocol.
    pub proxy_protocol: bool,
    /// `NGINX_HTTP2` off: no HTTP/2, so no gRPC.
    pub http2_off: bool,
}

/// `kubernetesOtlpGrpcEnvOf`: `NGINX_PROXY_PROTOCOL` and `NGINX_HTTP2` of a
/// gateway Pod or Deployment object; Kubernetes keeps the last entry of a
/// variable given twice (`extraEnv`).
pub fn otlp_grpc_env_of(workload: &Value) -> GatewayEnv {
    let containers = at(workload, &["spec", "template", "spec", "containers"])
        .and_then(Value::as_array)
        .or_else(|| at(workload, &["spec", "containers"]).and_then(Value::as_array))
        .map_or(&[][..], Vec::as_slice);
    let mut proxy_protocol: Option<&str> = None;
    let mut http2: Option<&str> = None;
    for variable in containers.iter().flat_map(|container| {
        container
            .get("env")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
    }) {
        let Some(value) = variable.get("value").and_then(Value::as_str) else {
            continue;
        };
        match variable.get("name").and_then(Value::as_str) {
            Some("NGINX_PROXY_PROTOCOL") => proxy_protocol = Some(value),
            Some("NGINX_HTTP2") => http2 = Some(value),
            _ => {}
        }
    }
    let http2: String = http2
        .unwrap_or_default()
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    GatewayEnv {
        proxy_protocol: proxy_protocol.unwrap_or_default().trim() == "true",
        http2_off: ["off", "false", "no", "0"].contains(&http2.as_str()),
    }
}

/// A finding of the OTLP over gRPC check, as the doctor lists it.
fn finding_of_otlp_grpc(said: OtlpGrpcFinding) -> Finding {
    let entry = match said.level {
        "ok" => Finding::ok(said.id, said.message),
        "fix" => Finding::fix(said.id, said.message, said.fix),
        _ => Finding::warn(said.id, said.message, said.fix),
    };
    with_component(entry, "nginx")
}

/// The finding `oneuptime in-container otlp-grpc` printed in the app pod,
/// on its `LEVEL|ID|COMPONENT|MESSAGE|FIX` line; `None` when it printed
/// none, so it could not run there.
fn otlp_grpc_finding_said(result: &Finished) -> Option<Finding> {
    if result.error.is_some() {
        return None;
    }
    result.stdout.lines().rev().find_map(|line| {
        let mut parts = line.trim().splitn(5, '|');
        let level = parts.next()?;
        let id = parts.next()?;
        let component = parts.next()?;
        let message = parts.next()?;
        let fix = parts.next().unwrap_or_default();
        if !id.starts_with("otlp-grpc-") || message.is_empty() {
            return None;
        }
        let entry = match level {
            "ok" => Finding::ok(id, message),
            "warn" => Finding::warn(id, message, fix),
            "fix" => Finding::fix(id, message, fix),
            _ => return None,
        };
        Some(with_component(
            entry,
            if component.is_empty() {
                "nginx"
            } else {
                component
            },
        ))
    })
}

/// Runs the doctor of the Helm release kubectl reaches, and prints what it
/// found; the exit code: 0 when nothing is to fix, 1 when something is, 2
/// when a check could not run, or none could.
pub async fn run(
    args: &KubernetesDoctorArgs,
    console: &mut Console<'_>,
    runner: &dyn Runner,
    now: DateTime<Utc>,
) -> i32 {
    let json = args.json;
    let mut printer = Printer {
        console,
        json,
        quiet: !json && args.quiet,
        now,
    };
    let mut place = Place {
        context: args.context.clone().filter(|context| !context.is_empty()),
        namespace: args
            .namespace
            .clone()
            .filter(|namespace| !namespace.is_empty()),
        release: args.release.clone().filter(|release| !release.is_empty()),
        host: None,
    };
    let since = logs_since_of(&args.since);
    let problem = args.problem.clone().or_else(|| {
        since.is_none().then(|| OptionProblem {
            problem: format!(
                "--since {} is not a time to read the logs from.",
                args.since
            ),
            fix: Some(
                "Give how far back to read, such as --since 30m, --since 6h or --since 2d."
                    .to_string(),
            ),
        })
    });
    if let Some(problem) = problem {
        return printer.stop(
            &place,
            Finding::fix(
                "doctor-option-invalid",
                problem.problem,
                problem.fix.unwrap_or_else(|| {
                    format!("Run {DOCTOR_COMMAND} --help for the options it takes.")
                }),
            ),
            false,
        );
    }
    let since = since.unwrap_or_else(|| DEFAULT_SINCE.to_string());
    let given_context = place.context.clone();
    // The kubectl a person types in its fixes: with the context they named.
    let kubectl_words = given_context.as_deref().map_or_else(
        || "kubectl".to_string(),
        |context| format!("kubectl --context {context}"),
    );
    let mut kubectl = Kubectl {
        runner,
        context: None,
        namespace: String::new(),
        limit: args.kubectl_timeout,
        exec_limit: args.exec_timeout,
    };

    // kubectl, and whether it runs.
    let version = kubectl.bare(&["version", "--client=true", "--output=json"]);
    if version.error.as_deref() == Some("not-found") {
        return printer.stop(
            &place,
            skipped_finding(
                "kubectl-missing",
                "kubectl",
                "kubectl is not on PATH, so nothing could be checked".to_string(),
                format!("Install kubectl, with access to the cluster OneUptime runs in, then run {DOCTOR_COMMAND} again."),
            ),
            true,
        );
    }
    if !version.succeeded() && !kubectl.bare(&["version", "--client"]).succeeded() {
        return printer.stop(
            &place,
            skipped_finding(
                "kubectl-not-working",
                "kubectl",
                format!("kubectl does not run (kubectl version --client failed: {}), so nothing could be checked", why_of(&version)),
                format!("Run kubectl version --client and fix what it says, then run {DOCTOR_COMMAND} again."),
            ),
            true,
        );
    }
    if place.context.is_none() {
        let current = kubectl.bare(&["config", "current-context"]);
        place.context = current
            .succeeded()
            .then(|| current.stdout.trim().to_string())
            .filter(|context| !context.is_empty());
    }
    kubectl.context.clone_from(&place.context);
    let context_words = place
        .context
        .clone()
        .unwrap_or_else(|| "unknown".to_string());

    // Whether the cluster answers at all, before anything is asked of it.
    let reached = kubectl.kube(&["get", "--raw", "/version", "--request-timeout=10s"]);
    if !reached.succeeded() {
        let why = why_of(&reached);
        let entry = if names_missing_context(&why) {
            skipped_finding(
                "kube-context-missing",
                "cluster",
                format!(
                    "kubectl has no context named {} ({why}), so nothing could be checked",
                    place.context.as_deref().unwrap_or("null")
                ),
                "kubectl config get-contexts lists the ones it has: pass one with --kube-context."
                    .to_string(),
            )
        } else if ["Unauthorized", "must be logged in", "getting credentials"]
            .iter()
            .any(|words| why.contains(words))
            || why == "error: EOF"
        {
            skipped_finding(
                "cluster-credentials-refused",
                "cluster",
                format!("The cluster of context {context_words} did not accept your credentials ({why}), so nothing could be checked"),
                format!("Sign in to it again, or renew the token your kubeconfig holds, and run {DOCTOR_COMMAND} again."),
            )
        } else {
            skipped_finding(
                "cluster-unreachable",
                "cluster",
                format!("The cluster of context {context_words} cannot be reached ({why}), so nothing could be checked"),
                format!("Check that its address is right and reachable from here (a VPN, a bastion), and run {DOCTOR_COMMAND} again."),
            )
        };
        return printer.stop(&place, entry, true);
    }

    // The namespace OneUptime runs in: the one whose pods carry its label, when none was named.
    let namespace = match place.namespace.clone() {
        Some(namespace) => namespace,
        None => {
            let everywhere =
                kubectl.kube(&["get", "pods", "-A", "-l", "appname=oneuptime", "-o", "json"]);
            let mut found: Vec<String> = Vec::new();
            let mut own: Option<String> = None;
            if everywhere.succeeded() {
                for pod in items_of(json_of(&everywhere).as_ref()) {
                    let pod_namespace = text_at(pod, &["metadata", "namespace"]);
                    if !pod_namespace.is_empty()
                        && !found.iter().any(|known| known == pod_namespace)
                    {
                        found.push(pod_namespace.to_string());
                    }
                }
            } else {
                let minified =
                    kubectl.kube(&["config", "view", "--minify", "-o", "jsonpath={..namespace}"]);
                let own_namespace = Some(minified.stdout.trim())
                    .filter(|namespace| minified.succeeded() && !namespace.is_empty())
                    .unwrap_or("default")
                    .to_string();
                let labelled = kubectl.kube(&[
                    "-n",
                    &own_namespace,
                    "get",
                    "pods",
                    "-l",
                    "appname=oneuptime",
                    "-o",
                    "json",
                ]);
                if !items_of(json_of(&labelled).as_ref()).is_empty() {
                    found = vec![own_namespace.clone()];
                }
                own = Some(own_namespace);
            }
            if found.len() > 1 {
                found.sort();
                return printer.stop(
                    &place,
                    skipped_finding(
                        "namespace-ambiguous",
                        "cluster",
                        format!("OneUptime runs in more than one namespace ({}), so nothing was checked", found.join(", ")),
                        format!("Pass the one to check: {DOCTOR_COMMAND} --namespace <name>"),
                    ),
                    true,
                );
            }
            let Some(namespace) = found.into_iter().next() else {
                let listed = own
                    .map(|own| format!(": Kubernetes did not let you list pods in every namespace ({}), and the context's namespace, {own}, runs none of OneUptime's", why_of(&everywhere)))
                    .unwrap_or_default();
                return printer.stop(
                    &place,
                    skipped_finding(
                        "namespace-not-found",
                        "cluster",
                        format!("Could not find the namespace OneUptime runs in{listed}, so nothing was checked"),
                        "Pass --namespace <name>.".to_string(),
                    ),
                    true,
                );
            };
            namespace
        }
    };
    place.namespace = Some(namespace.clone());
    kubectl.namespace.clone_from(&namespace);

    // What Kubernetes lets this kubeconfig do in the namespace.
    if kubectl.can_i(&["list", "pods"]) == CanI::No {
        return printer.stop(
            &place,
            skipped_finding(
                "access-pods-refused",
                "access",
                format!("Kubernetes does not let you list pods in namespace {namespace}, so nothing could be checked"),
                format!("Ask your cluster's admin for the Role in the chart's docs/troubleshooting.md, which gives all the doctor needs. To see what you may do: {kubectl_words} auth can-i --list -n {namespace}"),
            ),
            true,
        );
    }
    let mut found = Found::default();
    let mut can_exec = kubectl.can_i(&["create", "pods", "--subresource=exec"]) != CanI::No;
    let mut can_read_logs = kubectl.can_i(&["get", "pods", "--subresource=log"]) != CanI::No;
    let can_list_events = kubectl.can_i(&["list", "events"]) != CanI::No;
    let can_list_claims = kubectl.can_i(&["list", "persistentvolumeclaims"]) != CanI::No;
    for (can, refusal) in [
        (can_exec, &EXEC_REFUSAL),
        (can_read_logs, &LOGS_REFUSAL),
        (can_list_events, &EVENTS_REFUSAL),
        (can_list_claims, &VOLUMES_REFUSAL),
    ] {
        if !can {
            found.skip(refused_finding(refusal, &namespace, &kubectl_words, None));
        }
    }

    // The namespace's pods, read once.
    let pods_read = kubectl.kc(&["get", "pods", "-o", "json"]);
    let pods_json = json_of(&pods_read);
    let pods = items_of(pods_json.as_ref());
    let release = match place.release.clone() {
        Some(release) => release,
        None => pods
            .iter()
            .filter(|pod| label_of(pod, "appname") == "oneuptime")
            .map(|pod| label_of(pod, "app"))
            .find(|app| app.ends_with("-app"))
            .map_or_else(
                || "oneuptime".to_string(),
                |app| app[..app.len() - "-app".len()].to_string(),
            ),
    };
    place.release = Some(release.clone());
    let words = ServerWords::kubernetes(&namespace, &release, &kubectl_words, DOCTOR_COMMAND);
    let events = if can_list_events {
        events_of(json_of(&kubectl.kc(&["get", "events", "-o", "json"])).as_ref())
    } else {
        Vec::new()
    };
    let ours: Vec<&Value> = pods
        .iter()
        .filter(|pod| is_oneuptime_pod(pod, &release))
        .collect();
    if !pods_read.succeeded() {
        found.skip(skipped_finding(
            "pods-unchecked",
            "cluster",
            format!("Could not list OneUptime's pods in namespace {namespace} ({}), so their health was not checked", why_of(&pods_read)),
            format!("Run {kubectl_words} -n {namespace} get pods and fix what it says, then run {DOCTOR_COMMAND} again."),
        ));
    } else if ours.is_empty() {
        found.add([with_component(
            Finding::fix(
                "pods-missing",
                format!("No pods found with label appname=oneuptime or app.kubernetes.io/instance={release} in namespace {namespace}"),
                format!("Check that the Helm release is installed: helm -n {namespace} list"),
            ),
            "cluster",
        )]);
    } else {
        // Pending pods no node was found for.
        let pending: Vec<&str> = ours
            .iter()
            .filter(|pod| {
                text_at(pod, &["status", "phase"]) == "Pending"
                    && text_at(pod, &["spec", "nodeName"]).is_empty()
            })
            .map(|pod| name_of(pod))
            .collect();
        if let Some(first) = pending.first() {
            let scheduler = latest_event_of(&events, "Pod", first, Some("FailedScheduling"), None);
            found.add([with_component(Finding::fix(
                "pods-pending",
                format!("Pods are Pending and not scheduled: {}{}", pending.join(", "), if scheduler.is_empty() { String::new() } else { format!(" (the scheduler says: {scheduler})") }),
                format!("Run kubectl -n {namespace} describe pod <name> for each; common causes are too little CPU or memory in the cluster, or PersistentVolumeClaims that cannot bind. Add nodes or lower resource requests in values.yaml."),
            ), "scheduler")]);
        }
        // Each container's state; the log of one that stopped, while Kubernetes lets it be read.
        let mut read_crash = |pod: &str, container: &str| -> CrashRead {
            if !can_read_logs {
                return CrashRead {
                    log: None,
                    log_why_not: Some(format!("Its log was not read: Kubernetes does not let you read pod logs in {namespace}.")),
                };
            }
            let read = kubectl.kc(&["logs", pod, "-c", container, "--previous", "--tail=200"]);
            if read.succeeded() {
                return CrashRead {
                    log: Some(read.stdout),
                    log_why_not: None,
                };
            }
            if is_refused(&read) {
                can_read_logs = false;
                refused_once(&mut found, &LOGS_REFUSAL, &namespace, &kubectl_words, &read);
                return CrashRead {
                    log: None,
                    log_why_not: Some("Its log was not read: Kubernetes refused it.".to_string()),
                };
            }
            CrashRead {
                log: None,
                log_why_not: Some(format!("Its log could not be read: {}", why_of(&read))),
            }
        };
        let signals = pod_signal_findings(
            pods,
            &events,
            now,
            &namespace,
            can_list_events,
            &mut read_crash,
        );
        found.add(signals.findings);
        // The nodes the pods run on: the cluster's, which a kubeconfig of one namespace may not read.
        if !signals.nodes.is_empty() {
            let nodes_read = kubectl.kube(&["get", "nodes", "-o", "json"]);
            if nodes_read.succeeded() {
                found.add(node_findings(json_of(&nodes_read).as_ref(), &signals.nodes));
            } else {
                found.add([Finding::note(
                    "nodes-unchecked",
                    format!(
                        "The nodes' conditions were not read: {}",
                        why_of(&nodes_read)
                    ),
                )]);
            }
        }
    }

    // The migrate Job of the last upgrade.
    let migrate_label = format!("app={release}-migrate");
    let jobs_read = kubectl.kc(&["get", "jobs", "-l", &migrate_label, "-o", "json"]);
    if !jobs_read.succeeded() {
        if is_refused(&jobs_read) {
            refused_once(
                &mut found,
                &JOBS_REFUSAL,
                &namespace,
                &kubectl_words,
                &jobs_read,
            );
        } else {
            found.skip(unread(
                "migrate-jobs-unchecked",
                "migrate",
                format!("Could not list the migrate Jobs ({})", why_of(&jobs_read)),
            ));
        }
    } else {
        let given = MigrateGiven {
            now,
            namespace: &namespace,
            release: &release,
            kubectl: &kubectl_words,
            context: given_context.as_deref(),
        };
        // The end of the Job's log, read only for a Job that failed or runs on.
        let mut read_log = |job: &str| -> Vec<String> {
            if !can_read_logs {
                return Vec::new();
            }
            let job_log = kubectl.kc(&["logs", &format!("job/{job}"), "--tail=30"]);
            if job_log.succeeded() {
                job_log.stdout.split('\n').map(str::to_string).collect()
            } else {
                Vec::new()
            }
        };
        found.add(migrate_job_findings(
            json_of(&jobs_read).as_ref(),
            &given,
            &mut read_log,
        ));
    }

    // The PersistentVolumeClaims.
    if can_list_claims {
        let claims_read = kubectl.kc(&["get", "pvc", "-o", "json"]);
        if !claims_read.succeeded() {
            if is_refused(&claims_read) {
                refused_once(
                    &mut found,
                    &VOLUMES_REFUSAL,
                    &namespace,
                    &kubectl_words,
                    &claims_read,
                );
            } else {
                found.skip(unread(
                    "volumes-unchecked",
                    "storage",
                    format!(
                        "Could not list the PersistentVolumeClaims ({})",
                        why_of(&claims_read)
                    ),
                ));
            }
        } else {
            let claims = json_of(&claims_read);
            let is_any_pending = items_of(claims.as_ref())
                .iter()
                .any(|claim| text_at(claim, &["status", "phase"]) == "Pending");
            let classes = if is_any_pending {
                json_of(&kubectl.kube(&["get", "storageclass", "-o", "json"]))
            } else {
                None
            };
            found.add(claim_findings(
                claims.as_ref(),
                classes.as_ref(),
                &events,
                &namespace,
                &kubectl_words,
            ));
        }
    }

    // The HorizontalPodAutoscalers.
    let hpas_read = kubectl.kc(&["get", "hpa", "-o", "json"]);
    if !hpas_read.succeeded() {
        if is_refused(&hpas_read) {
            refused_once(
                &mut found,
                &AUTOSCALERS_REFUSAL,
                &namespace,
                &kubectl_words,
                &hpas_read,
            );
        } else {
            found.skip(unread(
                "autoscaling-unchecked",
                "autoscaling",
                format!(
                    "Could not list the HorizontalPodAutoscalers ({})",
                    why_of(&hpas_read)
                ),
            ));
        }
    } else {
        found.add(autoscaling_findings(json_of(&hpas_read).as_ref()));
    }

    // What the chart found in your values: said here, and so left out of OneUptime's own answer.
    let chart_map = format!("{release}-chart-findings");
    let chart_read = kubectl.kc(&["get", "configmap", &chart_map, "-o", "json"]);
    let chart_findings_said = chart_read.succeeded();
    if chart_findings_said {
        let config_map = json_of(&chart_read).unwrap_or(Value::Null);
        found.add(chart_findings_of(text_at(
            &config_map,
            &["data", "findings.txt"],
        )));
    } else {
        found.add([Finding::note(
            "chart-configuration-unread",
            format!("No {chart_map} ConfigMap could be read: the chart is from before it (the next helm upgrade adds it), or you may not read ConfigMaps in {namespace}."),
        )]);
    }

    // OneUptime's own checks, asked inside the app pod with the key it runs with.
    let app_pod = ready_pod_of(pods, &release, "app");
    let mut public_url: Option<String> = None;
    if let Some(pod) = app_pod {
        let mut environment: Vec<(&str, &str)> = Vec::new();
        for container in at(pod, &["spec", "containers"])
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            for variable in container
                .get("env")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
            {
                let name = text_at(variable, &["name"]);
                if let Some(value) = variable.get("value").and_then(Value::as_str) {
                    if !environment.iter().any(|(known, _)| *known == name) {
                        environment.push((name, value));
                    }
                }
            }
        }
        let setting = |name: &str| {
            environment
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, value)| value.trim())
                .unwrap_or_default()
        };
        let host_setting = setting("HOST");
        let protocol = if Some(setting("HTTP_PROTOCOL"))
            .filter(|p| !p.is_empty())
            .unwrap_or("http")
            == "https"
        {
            "https"
        } else {
            "http"
        };
        if !host_setting.is_empty() && !is_loopback_host(host_setting) {
            place.host = Some(host_setting.to_string());
            public_url = Some(format!("{protocol}://{host_setting}"));
        }
    }
    let mut server_answer: Option<Value> = None;
    // A pod that could not run oneuptime is not asked again for the OTLP over gRPC check.
    let mut app_exec_failed = false;
    if pods_read.succeeded() && app_pod.is_none() {
        found.add([with_component(
            Finding::fix(
                "app-pod-missing",
                "No app pod is running, so OneUptime cannot say how it is",
                format!("kubectl -n {namespace} describe pod -l app={release}-app, and read its events and logs."),
            ),
            "app",
        )]);
    } else if let Some(pod) = app_pod.filter(|_| can_exec) {
        let pod_name = name_of(pod);
        let asked = kubectl.kc_exec(&[
            "exec",
            pod_name,
            "--",
            "oneuptime",
            "in-container",
            "doctor",
        ]);
        // A command that did not finish in time is OneUptime not answering in time.
        let answer = if asked.did_time_out() {
            Some(AppAnswer::Failed {
                code: "ETIMEDOUT".to_string(),
                key_file: None,
            })
        } else {
            app_answer_of(&asked)
        };
        match answer {
            None if is_refused(&asked) => {
                can_exec = false;
                refused_once(
                    &mut found,
                    &EXEC_REFUSAL,
                    &namespace,
                    &kubectl_words,
                    &asked,
                );
            }
            None => {
                app_exec_failed = true;
                let (cause, fix) = app_exec_failure_of(pod, &release, &namespace, &asked);
                found.skip(skipped_finding(
                    "server-unchecked",
                    "app",
                    format!("Could not run oneuptime in the app pod {pod_name}{cause}, so OneUptime could not say how its databases, migrations, queues and setup are"),
                    fix,
                ));
            }
            Some(answer) => {
                found.add(
                    app_server_findings(&answer, public_url.as_deref(), &words)
                        .into_iter()
                        .filter(|entry| {
                            !(chart_findings_said
                                && entry
                                    .id
                                    .as_deref()
                                    .is_some_and(|id| id.starts_with("chart-configuration-")))
                        }),
                );
                if let AppAnswer::Answered { answer, .. } = &answer {
                    if let Some(json) = answer.json.as_ref().filter(|_| answer.status == 200) {
                        found.add(products_findings_with_words(
                            json.get("products"),
                            public_url.as_deref(),
                            &words,
                        ));
                        server_answer = Some(json.clone());
                    }
                }
            }
        }
    }

    // The address people open, from this computer.
    if let (Some(base), Some(host)) = (public_url.as_deref(), place.host.clone()) {
        let proof = server_answer
            .as_ref()
            .and_then(|answer| answer.get("addressProof"))
            .and_then(Value::as_str)
            .filter(|proof| is_address_proof(proof))
            .map(str::to_string);
        let url = match &proof {
            Some(proof) => format!("{base}/status-page-api/custom-domain-readiness/{proof}"),
            None => format!("{base}/"),
        };
        let answer = request_from_here(&url).await;
        found.add(address_from_here_findings(
            base,
            &host,
            proof.as_deref(),
            &answer,
        ));
    }

    // The gateway Service's OTLP over gRPC port (nginx.ports.otlpGrpc, #13104).
    let gateway = format!("{release}-nginx");
    let service_read = kubectl.kc(&["get", "service", &gateway, "-o", "json"]);
    if !service_read.succeeded() {
        let why = why_of(&service_read);
        // No such Service: the chart's gateway is off, so there is no port to check.
        if !(why.contains("NotFound") || why.contains("not found")) {
            if is_refused(&service_read) {
                refused_once(
                    &mut found,
                    &SERVICES_REFUSAL,
                    &namespace,
                    &kubectl_words,
                    &service_read,
                );
            } else {
                found.skip(unread(
                    "otlp-grpc-unchecked",
                    "nginx",
                    format!("Could not read the Service {gateway} ({why}), so its OTLP over gRPC port was not checked"),
                ));
            }
        }
    } else if let Some(otlp) = otlp_grpc_service_of(json_of(&service_read).as_ref()) {
        let gateway_pod = ready_pod_of(pods, &release, "nginx").or_else(|| {
            ours.iter()
                .copied()
                .find(|pod| component_of(pod, &release) == "nginx")
        });
        let gateway_env = match gateway_pod {
            Some(pod) => otlp_grpc_env_of(pod),
            None => json_of(&kubectl.kc(&["get", "deployment", &gateway, "-o", "json"]))
                .map(|deployment| otlp_grpc_env_of(&deployment))
                .unwrap_or_default(),
        };
        let asked_at = |mode: &str, address: &str| OtlpGrpcArgs {
            mode: mode.to_string(),
            address: address.to_string(),
            port: otlp.port,
            release: release.clone(),
            namespace: namespace.clone(),
            kubectl: kubectl_words.clone(),
            proxy_protocol: gateway_env.proxy_protocol,
            http2_off: gateway_env.http2_off,
        };
        let mut http2_off_reported = false;
        if let Some(pod) = app_pod.filter(|_| can_exec && !app_exec_failed) {
            let pod_name = name_of(pod);
            let port = otlp.port.to_string();
            let asked = kubectl.kc_exec(&[
                "exec",
                pod_name,
                "--",
                "oneuptime",
                "in-container",
                "otlp-grpc",
                "cluster",
                &gateway,
                &port,
                &release,
                &namespace,
                &kubectl_words,
                if gateway_env.proxy_protocol {
                    "true"
                } else {
                    "false"
                },
                if gateway_env.http2_off {
                    "true"
                } else {
                    "false"
                },
            ]);
            // One that did not finish in time is said as no answer in time, as diagnose.sh says it.
            let said = if asked.did_time_out() {
                otlp_grpc_finding_of(
                    &asked_at("cluster", &gateway),
                    &OtlpGrpcAnswer::failed("ETIMEDOUT"),
                )
                .map(finding_of_otlp_grpc)
            } else {
                otlp_grpc_finding_said(&asked)
            };
            match said {
                Some(entry) => {
                    http2_off_reported = entry.id.as_deref() == Some("otlp-grpc-http2-off");
                    found.add([entry]);
                }
                None if is_refused(&asked) => {
                    refused_once(
                        &mut found,
                        &EXEC_REFUSAL,
                        &namespace,
                        &kubectl_words,
                        &asked,
                    );
                }
                None => {
                    let (cause, fix) = app_exec_failure_of(pod, &release, &namespace, &asked);
                    found.skip(skipped_finding(
                        "otlp-grpc-unchecked",
                        "nginx",
                        format!("Could not run oneuptime in the app pod {pod_name}{cause}, so the gateway's OTLP over gRPC port ({gateway}:{}) was not checked", otlp.port),
                        fix,
                    ));
                }
            }
        }
        if let Some(external) = otlp
            .external_address
            .as_deref()
            .filter(|_| !http2_off_reported)
        {
            let answer = ask_otlp_grpc(external, otlp.port, false).await;
            found.add(
                otlp_grpc_finding_of(&asked_at("from-here", external), &answer)
                    .map(finding_of_otlp_grpc),
            );
        }
    }

    // With --logs, the errors each component logged in the window.
    let mut log_lines: Vec<String> = Vec::new();
    // --since and --component read the logs too, as diagnose.sh's.
    let wants_logs = args.logs || args.component.is_some();
    if wants_logs && can_read_logs && !ours.is_empty() {
        let mut known: Vec<String> = Vec::new();
        for pod in &ours {
            let component = component_of(pod, &release);
            if !known.contains(&component) {
                known.push(component);
            }
        }
        known.sort();
        let component_given = args.component.as_deref().filter(|c| !c.is_empty());
        let components: Vec<&String> = known
            .iter()
            .filter(|component| component_given.is_none_or(|given| given == component.as_str()))
            .collect();
        log_lines.push(String::new());
        log_lines.push(format!(
            "Errors logged {}{}:",
            logs_window_words(&since),
            component_given
                .map(|component| format!(" by {component}"))
                .unwrap_or_default()
        ));
        if components.is_empty() {
            let known_words = if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            };
            let component = component_given.unwrap_or_default();
            log_lines.push(format!(
                "  \u{2022} No OneUptime pod is of component {component}. Its components: {known_words}."
            ));
            found.skip(skipped_finding(
                "logs-component-unknown",
                "logs",
                format!("No OneUptime pod is of component {component}, so no log was read"),
                format!("Run it again with --component and one of: {known_words}."),
            ));
        }
        let since_flag = format!("--since={since}");
        for component in components {
            let mut pods_read_count = 0;
            let mut count = 0;
            let mut last: Vec<LoggedError> = Vec::new();
            for pod in ours
                .iter()
                .filter(|pod| component_of(pod, &release) == *component)
            {
                let reads = log_reads_of(pod);
                if !reads.is_empty() {
                    pods_read_count += 1;
                }
                for entry in reads {
                    let mut log_args = vec![
                        "logs",
                        name_of(pod),
                        "-c",
                        &entry.container,
                        "--timestamps",
                        &since_flag,
                    ];
                    if entry.previous {
                        log_args.push("--previous");
                    }
                    let read = kubectl.kc(&log_args);
                    if !read.succeeded() {
                        // The kubelet keeps one run before the last, while the pod lives.
                        let why = why_of(&read);
                        if !(entry.previous && why.contains("not found")) {
                            log_lines.push(format!(
                                "  \u{2022} Could not read the log of {}: {why}",
                                entry.who
                            ));
                        }
                        continue;
                    }
                    let (logged, errors) =
                        log_errors_of(&read.stdout, LOG_ERRORS_SHOWN, &entry.who);
                    count += logged;
                    last.extend(errors);
                }
            }
            let pod_words = format!(
                "{pods_read_count} {}",
                if pods_read_count == 1 { "pod" } else { "pods" }
            );
            if count == 0 {
                log_lines.push(format!("  \u{2713} {component} ({pod_words}): no errors"));
                continue;
            }
            log_lines.push(format!(
                "  ! {component} ({pod_words}): {}{}:",
                if count == 1 {
                    "1 error".to_string()
                } else {
                    format!("{count} errors")
                },
                if count > LOG_ERRORS_SHOWN {
                    format!(", the last {LOG_ERRORS_SHOWN}")
                } else {
                    String::new()
                }
            ));
            last.sort_by(|a, b| a.key.cmp(&b.key));
            let shown_from = last.len().saturating_sub(LOG_ERRORS_SHOWN);
            for entry in &last[shown_from..] {
                log_lines.push(format!("        {}  {}", entry.who, entry.text));
            }
        }
        log_lines.push(format!(
            "  To read the logs whole: {kubectl_words} logs -n {namespace} -l appname=oneuptime --all-containers --prefix --timestamps {since_flag} --tail=-1"
        ));
    }

    let code = found.code();
    if printer.json || printer.quiet {
        let summary = summary_of(&found.findings);
        return printer.ended(&place, &found, server_answer.as_ref(), &summary, code);
    }
    printer.console.say(&format!(
        "Checking OneUptime on Kubernetes: namespace {namespace}, release {release}{}.",
        place
            .context
            .as_deref()
            .map(|context| format!(", context {context}"))
            .unwrap_or_default()
    ));
    let problems: Vec<&Finding> = found
        .of_level(Level::Fix)
        .chain(found.of_level(Level::Warn))
        .collect();
    let shown_findings = problems
        .iter()
        .copied()
        .chain(found.of_level(Level::Note))
        .chain(found.of_level(Level::Ok).filter(|_| args.all));
    for entry in shown_findings {
        printer.console.say(&entry.text());
    }
    for line in &log_lines {
        printer.console.say(line);
    }
    printer.console.say("");
    printer.console.say(&summary_of(&found.findings));
    if !problems.is_empty() {
        printer.console.say(&format!(
            "The Kubernetes guide has more: {KUBERNETES_DOCS_URL}"
        ));
    }
    code
}

/// Runs the doctor against this computer's `kubectl`, with its terminal.
pub async fn main(args: &KubernetesDoctorArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    run(args, &mut console, &crate::runner::SystemRunner, Utc::now()).await
}

#[cfg(test)]
mod tests {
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
