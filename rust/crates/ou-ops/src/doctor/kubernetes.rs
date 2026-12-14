//! `oneuptime doctor --kubernetes` (`Scripts/Install/KubernetesDoctor.js`):
//! checks a OneUptime Helm release on Kubernetes via `kubectl`, reports
//! findings in the same human format and JSON schema (`DoctorReport.schema.json`,
//! `tool: "oneuptime-doctor"`, `target.kind: "kubernetes"`) as Compose doctor.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use serde_json::Value;

use super::finding::{
    quiet_lines_of, report_finding_of, report_id_of, summary_of, Finding, Level, Report, Skipped,
    Target,
};
use super::server::{products_findings, server_findings, skipped_of};
use crate::console::Console;
use crate::http::{Answer, Asked};
use crate::runner::{Command, Finished, Runner};

const KUBERNETES_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/kubernetes#troubleshooting";
const DOCTOR_COMMAND: &str = "oneuptime doctor --kubernetes";
const RESTARTS_WORTH_A_LOOK: i64 = 5;
const NOT_READY_AFTER_SECONDS: i64 = 300;
const MIGRATE_SLOW_AFTER_SECONDS: i64 = 900;
const RECENT_MOUNT_SECONDS: i64 = 3600;
const CRASH_LOG_LINES: usize = 20;
const LOG_ERRORS_SHOWN: usize = 10;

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

/// Options for `oneuptime doctor --kubernetes`.
#[derive(Debug, Clone)]
pub struct KubernetesDoctorArgs {
    /// Kubernetes namespace (`-n` / `--namespace`).
    pub namespace: Option<String>,
    /// Helm release name (`-r` / `--release`).
    pub release: Option<String>,
    /// kubeconfig context (`--context` / `--kube-context`).
    pub context: Option<String>,
    /// Specific OneUptime component to inspect logs for (`--component`).
    pub component: Option<String>,
    /// Emit `DoctorReport.schema.json` v1 JSON.
    pub json: bool,
    /// Print only what needs attention.
    pub quiet: bool,
    /// Print passing checks as well.
    pub all: bool,
    /// Inspect recent error log lines across components.
    pub logs: bool,
    /// Log lookback window (`--since`, e.g. `1h`, `30m`, `2d`).
    pub since: String,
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
            since: "1h".to_string(),
        }
    }
}

/// Normalizes `--since` to a duration `kubectl logs --since=...` accepts
/// (`2d` -> `48h`), or `None` if invalid.
pub fn logs_since_of(given: &str) -> Option<String> {
    let text = given.trim();
    if text.is_empty() {
        return None;
    }
    let last = text.chars().last()?;
    if matches!(last, 'd' | 'h' | 'm' | 's') {
        let digits = &text[..text.len() - 1];
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            let count: u64 = digits.parse().ok()?;
            if count == 0 {
                return None;
            }
            return Some(if last == 'd' {
                format!("{}h", count.saturating_mul(24))
            } else {
                format!("{count}{last}")
            });
        }
    }
    // Compound Go duration such as `1h30m`
    let mut rest = text;
    let mut has_nonzero = false;
    while !rest.is_empty() {
        let num_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        if num_len == 0 || num_len >= rest.len() {
            return None;
        }
        let num_part = &rest[..num_len];
        if num_part.bytes().any(|b| matches!(b, b'1'..=b'9')) {
            has_nonzero = true;
        }
        let unit = rest.as_bytes()[num_len];
        if !matches!(unit, b'h' | b'm' | b's') {
            return None;
        }
        rest = &rest[num_len + 1..];
    }
    has_nonzero.then(|| text.to_string())
}

fn one_line(text: &str, limit: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > limit {
        format!("{}...", collapsed.chars().take(limit).collect::<String>())
    } else {
        collapsed
    }
}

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

fn seconds_since(iso: &str, now: DateTime<Utc>) -> Option<i64> {
    let parsed = DateTime::parse_from_rfc3339(iso.trim()).ok()?;
    Some((now.timestamp() - parsed.timestamp()).max(0))
}

fn is_error_log_line(line: &str) -> bool {
    if line.trim_start().starts_with("at ") && line.starts_with(char::is_whitespace) {
        return false;
    }
    let lower = line.to_ascii_lowercase();
    for word in [
        "error",
        "fatal",
        "exception",
        "panic",
        "failed",
        "unhandled",
    ] {
        for (idx, _) in lower.match_indices(word) {
            let before_ok = idx == 0
                || !lower.as_bytes()[idx - 1].is_ascii_alphanumeric()
                    && lower.as_bytes()[idx - 1] != b'_';
            let after_idx = idx + word.len();
            let after_ok = after_idx >= lower.len()
                || !lower.as_bytes()[after_idx].is_ascii_alphanumeric()
                    && lower.as_bytes()[after_idx] != b'_';
            if before_ok && after_ok {
                return true;
            }
        }
    }
    false
}

fn kubectl_why(result: &Finished) -> String {
    if let Some(err) = &result.error {
        if err == "not-found" {
            return "kubectl is not on PATH".to_string();
        }
        return err.clone();
    }
    for raw in result.stderr.lines() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("Defaulted container ")
            || line.starts_with("Warning: ")
        {
            continue;
        }
        return one_line(line, 300);
    }
    "kubectl gave no reason".to_string()
}

fn is_forbidden(result: &Finished) -> bool {
    result.stderr.contains("(Forbidden)") || result.stderr.contains("Forbidden")
}

fn kubectl(runner: &dyn Runner, context: Option<&str>, args: &[&str]) -> Finished {
    let mut full: Vec<String> = Vec::new();
    if let Some(ctx) = context.filter(|c| !c.is_empty()) {
        full.push("--context".to_string());
        full.push(ctx.to_string());
    }
    full.extend(args.iter().map(|s| (*s).to_string()));
    runner.run(&Command::new("kubectl", full))
}

fn parse_json(result: &Finished) -> Option<Value> {
    if !result.succeeded() {
        return None;
    }
    serde_json::from_str(&result.stdout).ok()
}

fn items_of(value: Option<&Value>) -> &[Value] {
    value
        .and_then(|v| v.get("items"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn metadata_name(obj: &Value) -> &str {
    obj.get("metadata")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn label_of<'a>(obj: &'a Value, key: &str) -> &'a str {
    obj.get("metadata")
        .and_then(|m| m.get("labels"))
        .and_then(|l| l.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn is_oneuptime_pod(pod: &Value, release: &str) -> bool {
    label_of(pod, "appname") == "oneuptime"
        || (!release.is_empty() && label_of(pod, "app.kubernetes.io/instance") == release)
        || label_of(pod, "cnpg.io/cluster") == format!("{release}-postgresql-cnpg")
        || label_of(pod, "clickhouse.altinity.com/chi") == format!("{release}-clickhouse-altinity")
}

fn component_of(pod: &Value, release: &str) -> String {
    let app = label_of(pod, "app");
    if let Some(stripped) = app.strip_prefix(&format!("{release}-")) {
        return stripped.to_string();
    }
    if label_of(pod, "cnpg.io/cluster") == format!("{release}-postgresql-cnpg") {
        return "postgresql".to_string();
    }
    if label_of(pod, "clickhouse.altinity.com/chi") == format!("{release}-clickhouse-altinity") {
        return "clickhouse".to_string();
    }
    let k8s_name = label_of(pod, "app.kubernetes.io/name");
    if !k8s_name.is_empty() {
        return k8s_name.to_string();
    }
    if !app.is_empty() {
        return app.to_string();
    }
    metadata_name(pod).to_string()
}

fn discover_release(pods: &[Value]) -> Option<String> {
    for pod in pods {
        let app = label_of(pod, "app");
        if let Some(prefix) = app.strip_suffix("-app") {
            if !prefix.is_empty() {
                return Some(prefix.to_string());
            }
        }
    }
    for pod in pods {
        if label_of(pod, "appname") == "oneuptime" {
            let instance = label_of(pod, "app.kubernetes.io/instance");
            if !instance.is_empty() {
                return Some(instance.to_string());
            }
        }
    }
    None
}

fn pod_condition<'a>(pod: &'a Value, cond_type: &str) -> Option<&'a Value> {
    pod.get("status")?
        .get("conditions")?
        .as_array()?
        .iter()
        .find(|c| c.get("type").and_then(Value::as_str) == Some(cond_type))
}

#[derive(Debug, Clone)]
struct KubeEvent {
    kind: String,
    name: String,
    reason: String,
    time: String,
    message: String,
}

fn extract_events(json: Option<&Value>) -> Vec<KubeEvent> {
    let mut list: Vec<KubeEvent> = items_of(json)
        .iter()
        .map(|ev| {
            let involved = ev.get("involvedObject");
            let time = ev
                .get("lastTimestamp")
                .or_else(|| ev.get("eventTime"))
                .or_else(|| ev.get("firstTimestamp"))
                .or_else(|| ev.get("metadata").and_then(|m| m.get("creationTimestamp")))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            KubeEvent {
                kind: involved
                    .and_then(|o| o.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                name: involved
                    .and_then(|o| o.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                reason: ev
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                time,
                message: one_line(
                    ev.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    300,
                ),
            }
        })
        .collect();
    list.sort_by(|a, b| b.time.cmp(&a.time));
    list
}

fn latest_event<'a>(
    events: &'a [KubeEvent],
    kind: &str,
    name: &str,
    reason: Option<&str>,
) -> Option<&'a KubeEvent> {
    events
        .iter()
        .find(|ev| ev.kind == kind && ev.name == name && reason.is_none_or(|r| ev.reason == r))
}

fn add_skipped(
    skipped: &mut Vec<Skipped>,
    id: &str,
    component: Option<&str>,
    title: String,
    fix: Option<String>,
) {
    skipped.push(Skipped {
        id: report_id_of(id),
        source: "host",
        component: component.map(str::to_string),
        title,
        fix,
    });
}

fn extract_marked_json(stdout: &str) -> Option<Value> {
    if let Ok(parsed) = serde_json::from_str::<Value>(stdout.trim()) {
        return Some(parsed);
    }
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if let Some((_, rest)) = trimmed.split_once("oneuptime-doctor-answer:") {
            if let Ok(parsed) = serde_json::from_str::<Value>(rest.trim()) {
                return Some(parsed);
            }
        }
        if trimmed.starts_with('{') {
            if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                return Some(parsed);
            }
        }
    }
    None
}

/// Runs Kubernetes doctor checks and writes human or JSON output to `console`.
/// Exit codes: 0 healthy, 1 findings to fix, 2 unable to run or skipped checks.
pub async fn run(
    args: &KubernetesDoctorArgs,
    console: &mut Console<'_>,
    runner: &dyn Runner,
    now: DateTime<Utc>,
) -> i32 {
    let as_json = args.json;
    let quiet = !as_json && args.quiet;
    let wants_logs = args.logs || args.component.is_some();

    let Some(since) = logs_since_of(&args.since) else {
        let finding = Finding::fix(
            "doctor-option-invalid",
            format!(
                "--since {} is not a time to read the logs from.",
                args.since
            ),
            "Give how far back to read, such as --since 30m, --since 6h or --since 2d.",
        );
        return emit_stopped(
            args,
            console,
            now,
            None,
            None,
            None,
            vec![finding],
            Vec::new(),
            2,
        );
    };

    let mut findings: Vec<Finding> = Vec::new();
    let mut skipped: Vec<Skipped> = Vec::new();

    // 1. Cluster connectivity & context
    let ctx_arg = args.context.as_deref();
    let version_res = kubectl(runner, ctx_arg, &["version", "-o", "json"]);
    if !version_res.succeeded() {
        let why = kubectl_why(&version_res);
        let id = if version_res.error.as_deref() == Some("not-found") {
            "kubectl-missing"
        } else {
            "cluster-unreachable"
        };
        let fix = if id == "kubectl-missing" {
            "Install kubectl and make sure it is on PATH, then run oneuptime doctor --kubernetes again.".to_string()
        } else {
            format!("Check your kubeconfig and cluster connectivity with kubectl cluster-info, then run {DOCTOR_COMMAND} again.")
        };
        findings.push(Finding::fix(
            id,
            format!("Could not reach the Kubernetes cluster ({why})."),
            fix,
        ));
        return emit_stopped(
            args,
            console,
            now,
            args.context.clone(),
            args.namespace.clone(),
            args.release.clone(),
            findings,
            skipped,
            2,
        );
    }

    let active_context = args.context.clone().or_else(|| {
        let res = kubectl(runner, None, &["config", "current-context"]);
        res.succeeded()
            .then(|| res.stdout.trim().to_string())
            .filter(|s| !s.is_empty())
    });

    let namespace = args.namespace.clone().unwrap_or_else(|| {
        let res = kubectl(
            runner,
            ctx_arg,
            &["config", "view", "--minify", "-o", "jsonpath={..namespace}"],
        );
        if res.succeeded() && !res.stdout.trim().is_empty() {
            res.stdout.trim().to_string()
        } else {
            "default".to_string()
        }
    });

    findings.push(Finding::ok(
        "cluster-reachable",
        format!(
            "Kubernetes cluster reachable (namespace {namespace}{}).",
            active_context
                .as_deref()
                .map(|c| format!(", context {c}"))
                .unwrap_or_default()
        ),
    ));

    // 2. Pods
    let pods_res = kubectl(
        runner,
        ctx_arg,
        &["get", "pods", "-n", &namespace, "-o", "json"],
    );
    if !pods_res.succeeded() {
        let why = kubectl_why(&pods_res);
        let id = if is_forbidden(&pods_res) {
            "access-pods-refused"
        } else {
            "pods-list-failed"
        };
        findings.push(Finding::fix(
            id,
            format!("Could not list pods in namespace {namespace} ({why})."),
            format!("Check RBAC permissions or the namespace name with kubectl -n {namespace} get pods."),
        ));
        return emit_stopped(
            args,
            console,
            now,
            active_context,
            Some(namespace),
            args.release.clone(),
            findings,
            skipped,
            2,
        );
    }
    let pods_json = parse_json(&pods_res);
    let all_pods = items_of(pods_json.as_ref());
    let release = args
        .release
        .clone()
        .or_else(|| discover_release(all_pods))
        .unwrap_or_else(|| "oneuptime".to_string());

    let ou_pods: Vec<&Value> = all_pods
        .iter()
        .filter(|pod| is_oneuptime_pod(pod, &release))
        .collect();
    if ou_pods.is_empty() {
        findings.push(Finding::fix(
            "no-oneuptime-pods",
            format!("No OneUptime pods found in namespace {namespace} for release {release}."),
            format!("Pass the namespace and release explicitly: {DOCTOR_COMMAND} -n <namespace> -r <release>."),
        ));
    } else {
        findings.push(Finding::ok(
            "pods-found",
            format!(
                "Found {} OneUptime pods in namespace {namespace} (release {release}).",
                ou_pods.len()
            ),
        ));
    }

    // 3. Events
    let events_res = kubectl(
        runner,
        ctx_arg,
        &["get", "events", "-n", &namespace, "-o", "json"],
    );
    let events = if events_res.succeeded() {
        extract_events(parse_json(&events_res).as_ref())
    } else {
        add_skipped(
            &mut skipped,
            "access-events-refused",
            Some("events"),
            format!(
                "Could not read namespace events ({}), so scheduling and volume mount errors could not be checked.",
                kubectl_why(&events_res)
            ),
            Some("Grant get/list on events in this namespace.".to_string()),
        );
        Vec::new()
    };

    // 4. Inspect every OneUptime pod
    let mut used_nodes: BTreeSet<String> = BTreeSet::new();
    let mut evicted_pods: Vec<String> = Vec::new();
    let mut pending_pods: Vec<String> = Vec::new();

    for pod in &ou_pods {
        let pod_name = metadata_name(pod);
        let status = pod.get("status");
        let phase = status
            .and_then(|s| s.get("phase"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let reason = status
            .and_then(|s| s.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or_default();

        if phase == "Failed" && reason == "Evicted" {
            let msg = one_line(
                status
                    .and_then(|s| s.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("evicted"),
                200,
            );
            evicted_pods.push(format!("{pod_name} ({msg})"));
            continue;
        }
        if phase == "Succeeded"
            || phase == "Failed"
            || pod
                .get("metadata")
                .and_then(|m| m.get("deletionTimestamp"))
                .is_some()
        {
            continue;
        }
        if let Some(node) = pod
            .get("spec")
            .and_then(|s| s.get("nodeName"))
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
        {
            used_nodes.insert(node.to_string());
        }
        if phase == "Pending" {
            pending_pods.push(pod_name.to_string());
        }

        let mut flagged_pod = false;
        let init_statuses = status
            .and_then(|s| s.get("initContainerStatuses"))
            .and_then(Value::as_array);
        let app_statuses = status
            .and_then(|s| s.get("containerStatuses"))
            .and_then(Value::as_array);

        let container_entries = init_statuses
            .into_iter()
            .flatten()
            .map(|c| (true, c))
            .chain(app_statuses.into_iter().flatten().map(|c| (false, c)));

        for (is_init, entry) in container_entries {
            let cname = entry
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let kind = if is_init {
                "Init container"
            } else {
                "Container"
            };
            let restarts = entry
                .get("restartCount")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let state = entry.get("state");
            let mut waiting = state
                .and_then(|s| s.get("waiting"))
                .and_then(|w| w.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let waiting_msg = one_line(
                state
                    .and_then(|s| s.get("waiting"))
                    .and_then(|w| w.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                240,
            );
            let terminated = state
                .and_then(|s| s.get("terminated"))
                .and_then(|t| t.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let last_term = entry.get("lastState").and_then(|ls| ls.get("terminated"));
            let last_reason = last_term
                .and_then(|t| t.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or_default();

            if is_init && !terminated.is_empty() && terminated != "Completed" && waiting.is_empty()
            {
                waiting = terminated.to_string();
            }

            if PULL_REASONS.contains(&waiting.as_str()) {
                flagged_pod = true;
                let mut f = Finding::fix(
                    "pod-image-pull",
                    format!("{kind} {cname} in pod {pod_name} cannot pull its image ({waiting})."),
                    format!("Check the image name, tag, and imagePullSecrets: kubectl -n {namespace} describe pod {pod_name}."),
                );
                f.component = Some(pod_name.to_string());
                if !waiting_msg.is_empty() {
                    f.details.push(waiting_msg);
                }
                findings.push(f);
            } else if NOT_CREATED_REASONS.contains(&waiting.as_str()) {
                flagged_pod = true;
                let mut f = Finding::fix(
                    "pod-container-config",
                    format!("{kind} {cname} in pod {pod_name} cannot be created ({waiting})."),
                    format!("Check missing Secrets or ConfigMaps referenced by the pod: kubectl -n {namespace} describe pod {pod_name}."),
                );
                f.component = Some(pod_name.to_string());
                if !waiting_msg.is_empty() {
                    f.details.push(waiting_msg);
                }
                findings.push(f);
            } else if CRASHING_REASONS.contains(&waiting.as_str()) || last_reason == "OOMKilled" {
                flagged_pod = true;
                let is_oom = waiting == "OOMKilled" || last_reason == "OOMKilled";
                let id = if is_oom {
                    "pod-oom-killed"
                } else {
                    "pod-crashing"
                };
                let reason_text = if is_oom {
                    "OOMKilled (out of memory)".to_string()
                } else {
                    waiting.clone()
                };
                let fix = if is_oom {
                    format!("Increase the memory limit for {cname} in your Helm values and upgrade the release, or inspect kubectl -n {namespace} describe pod {pod_name}.")
                } else {
                    format!("Inspect the container logs: kubectl -n {namespace} logs {pod_name} -c {cname} --previous")
                };
                let mut f = Finding::fix(
                    id,
                    format!("{kind} {cname} in pod {pod_name} is failing ({reason_text}, {restarts} restarts)."),
                    fix,
                );
                f.component = Some(pod_name.to_string());
                let prev = kubectl(
                    runner,
                    ctx_arg,
                    &[
                        "logs",
                        "-n",
                        &namespace,
                        pod_name,
                        "-c",
                        cname,
                        "--previous",
                        &format!("--tail={CRASH_LOG_LINES}"),
                    ],
                );
                if prev.succeeded() {
                    let lines: Vec<String> = prev
                        .stdout
                        .lines()
                        .filter(|l| !l.trim().is_empty())
                        .map(|l| one_line(l, 260))
                        .collect();
                    if !lines.is_empty() {
                        f.details.extend(lines.into_iter().take(CRASH_LOG_LINES));
                    }
                }
                findings.push(f);
            } else if restarts >= RESTARTS_WORTH_A_LOOK {
                let mut f = Finding::warn(
                    "pod-restarting",
                    format!("{kind} {cname} in pod {pod_name} has restarted {restarts} times."),
                    format!("Check why it restarted: kubectl -n {namespace} logs {pod_name} -c {cname} --previous"),
                );
                f.component = Some(pod_name.to_string());
                findings.push(f);
            }
        }

        if phase == "Running" && !flagged_pod {
            if let Some(ready_cond) = pod_condition(pod, "Ready") {
                if ready_cond.get("status").and_then(Value::as_str) != Some("True") {
                    let since_secs = ready_cond
                        .get("lastTransitionTime")
                        .and_then(Value::as_str)
                        .and_then(|t| seconds_since(t, now))
                        .unwrap_or(0);
                    if since_secs >= NOT_READY_AFTER_SECONDS {
                        let mut f = Finding::fix(
                            "pod-not-ready",
                            format!(
                                "Pod {pod_name} has been Running but not Ready for {}.",
                                span_words(since_secs)
                            ),
                            format!("Check its readiness probe and logs: kubectl -n {namespace} describe pod {pod_name}"),
                        );
                        f.component = Some(pod_name.to_string());
                        if let Some(ev) = latest_event(&events, "Pod", pod_name, Some("Unhealthy"))
                        {
                            f.details.push(ev.message.clone());
                        }
                        findings.push(f);
                    }
                }
            }
        }

        if let Some(ev) = latest_event(&events, "Pod", pod_name, Some("FailedMount")) {
            let recent =
                seconds_since(&ev.time, now).is_none_or(|secs| secs <= RECENT_MOUNT_SECONDS);
            if recent {
                let mut f = Finding::fix(
                    "volume-mount-failed",
                    format!("Pod {pod_name} could not mount a volume: {}", ev.message),
                    format!("Check the referenced Secret, ConfigMap, or PVC: kubectl -n {namespace} describe pod {pod_name}"),
                );
                f.component = Some(pod_name.to_string());
                findings.push(f);
            }
        }
    }

    for pod_name in pending_pods {
        let mut f = Finding::fix(
            "pod-pending",
            format!("Pod {pod_name} is Pending and has not been scheduled."),
            format!("Check cluster capacity, node selectors, and PVCs: kubectl -n {namespace} describe pod {pod_name}"),
        );
        f.component = Some(pod_name.clone());
        if let Some(ev) = latest_event(&events, "Pod", &pod_name, Some("FailedScheduling")) {
            f.details.push(ev.message.clone());
        }
        findings.push(f);
    }

    if !evicted_pods.is_empty() {
        let f = Finding::warn(
            "pod-evicted",
            format!(
                "{} OneUptime {} evicted: {}.",
                evicted_pods.len(),
                if evicted_pods.len() == 1 {
                    "pod was"
                } else {
                    "pods were"
                },
                evicted_pods.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
            ),
            format!("Check node disk and memory pressure, then remove old evicted pods: kubectl -n {namespace} get pods --field-selector=status.phase=Failed"),
        );
        findings.push(f);
    }

    // 5. Migrate Jobs
    let jobs_res = kubectl(
        runner,
        ctx_arg,
        &["get", "jobs", "-n", &namespace, "-o", "json"],
    );
    if jobs_res.succeeded() {
        for job in items_of(parse_json(&jobs_res).as_ref()) {
            let job_name = metadata_name(job);
            if !job_name.contains("migrate") {
                continue;
            }
            let status = job.get("status");
            let failed = status
                .and_then(|s| s.get("failed"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let active = status
                .and_then(|s| s.get("active"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let succeeded = status
                .and_then(|s| s.get("succeeded"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if failed > 0 && succeeded == 0 {
                let logs = kubectl(
                    runner,
                    ctx_arg,
                    &[
                        "logs",
                        "-n",
                        &namespace,
                        &format!("job/{job_name}"),
                        "--tail=20",
                    ],
                );
                let major_skip = logs.succeeded()
                    && logs
                        .stdout
                        .contains("Refusing to skip multiple major versions");
                let mut f = Finding::fix(
                    if major_skip {
                        "migrate-job-major-skip"
                    } else {
                        "migrate-job-failed"
                    },
                    if major_skip {
                        format!("Migrate Job {job_name} refused to skip multiple major versions.")
                    } else {
                        format!("Migrate Job {job_name} failed ({failed} failed attempts).")
                    },
                    if major_skip {
                        "Upgrade one major version at a time so each release's migrations run in order.".to_string()
                    } else {
                        format!("Read its logs: kubectl -n {namespace} logs job/{job_name}")
                    },
                );
                f.component = Some(job_name.to_string());
                if logs.succeeded() {
                    f.details.extend(
                        logs.stdout
                            .lines()
                            .filter(|l| !l.trim().is_empty())
                            .take(10)
                            .map(|l| one_line(l, 260)),
                    );
                }
                findings.push(f);
            } else if active > 0 {
                let elapsed = status
                    .and_then(|s| s.get("startTime"))
                    .and_then(Value::as_str)
                    .and_then(|t| seconds_since(t, now))
                    .unwrap_or(0);
                if elapsed >= MIGRATE_SLOW_AFTER_SECONDS {
                    let mut f = Finding::warn(
                        "migrate-job-slow",
                        format!(
                            "Migrate Job {job_name} has been running for {}.",
                            span_words(elapsed)
                        ),
                        format!(
                            "Follow its progress: kubectl -n {namespace} logs -f job/{job_name}"
                        ),
                    );
                    f.component = Some(job_name.to_string());
                    findings.push(f);
                }
            }
        }
    }

    // 6. PersistentVolumeClaims
    let pvc_res = kubectl(
        runner,
        ctx_arg,
        &["get", "pvc", "-n", &namespace, "-o", "json"],
    );
    if pvc_res.succeeded() {
        for pvc in items_of(parse_json(&pvc_res).as_ref()) {
            let pvc_name = metadata_name(pvc);
            let phase = pvc
                .get("status")
                .and_then(|s| s.get("phase"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            if phase == "Pending" {
                let mut f = Finding::fix(
                    "pvc-pending",
                    format!("PersistentVolumeClaim {pvc_name} is Pending and not bound."),
                    format!("Check its StorageClass and events: kubectl -n {namespace} describe pvc {pvc_name}"),
                );
                f.component = Some(pvc_name.to_string());
                if let Some(ev) = latest_event(&events, "PersistentVolumeClaim", pvc_name, None) {
                    f.details.push(ev.message.clone());
                }
                findings.push(f);
            }
        }
    } else if is_forbidden(&pvc_res) {
        add_skipped(
            &mut skipped,
            "access-pvcs-refused",
            Some("pvcs"),
            "Could not list PersistentVolumeClaims (Forbidden).".to_string(),
            Some("Grant get/list on persistentvolumeclaims in this namespace.".to_string()),
        );
    }

    // 7. HorizontalPodAutoscalers
    let hpa_res = kubectl(
        runner,
        ctx_arg,
        &["get", "hpa", "-n", &namespace, "-o", "json"],
    );
    if hpa_res.succeeded() {
        for hpa in items_of(parse_json(&hpa_res).as_ref()) {
            let hpa_name = metadata_name(hpa);
            let max = hpa
                .get("spec")
                .and_then(|s| s.get("maxReplicas"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let current = hpa
                .get("status")
                .and_then(|s| s.get("currentReplicas"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if max > 0 && current >= max {
                let mut f = Finding::warn(
                    "hpa-at-max",
                    format!("HorizontalPodAutoscaler {hpa_name} is at its maximum of {max} replicas."),
                    format!("Check load and consider raising maxReplicas for {hpa_name} in your Helm values."),
                );
                f.component = Some(hpa_name.to_string());
                findings.push(f);
            }
        }
    }

    // 8. Nodes running OneUptime pods
    if !used_nodes.is_empty() {
        let nodes_res = kubectl(runner, ctx_arg, &["get", "nodes", "-o", "json"]);
        if nodes_res.succeeded() {
            for node in items_of(parse_json(&nodes_res).as_ref()) {
                let node_name = metadata_name(node);
                if !used_nodes.contains(node_name) {
                    continue;
                }
                if let Some(conditions) = node
                    .get("status")
                    .and_then(|s| s.get("conditions"))
                    .and_then(Value::as_array)
                {
                    for cond in conditions {
                        let ctype = cond.get("type").and_then(Value::as_str).unwrap_or_default();
                        let cstatus = cond
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if ctype == "Ready" && cstatus != "True" {
                            let mut f = Finding::fix(
                                "node-not-ready",
                                format!("Node {node_name}, running OneUptime pods, is NotReady."),
                                format!("Inspect the node: kubectl describe node {node_name}"),
                            );
                            f.component = Some(node_name.to_string());
                            findings.push(f);
                        } else if matches!(ctype, "MemoryPressure" | "DiskPressure" | "PIDPressure")
                            && cstatus == "True"
                        {
                            let mut f = Finding::fix(
                                "node-pressure",
                                format!("Node {node_name} reports {ctype}."),
                                format!("Free resources or scale nodes: kubectl describe node {node_name}"),
                            );
                            f.component = Some(node_name.to_string());
                            findings.push(f);
                        }
                    }
                }
            }
        }
    }

    // 9. In-pod OneUptime health check via kubectl exec
    let app_pod = ou_pods
        .iter()
        .copied()
        .filter(|pod| {
            component_of(pod, &release) == "app"
                && pod
                    .get("status")
                    .and_then(|s| s.get("phase"))
                    .and_then(Value::as_str)
                    == Some("Running")
        })
        .max_by_key(|pod| {
            usize::from(
                pod_condition(pod, "Ready")
                    .and_then(|c| c.get("status"))
                    .and_then(Value::as_str)
                    == Some("True"),
            )
        });

    let mut server_answer: Option<Value> = None;
    let mut host: Option<String> = None;
    if let Some(pod) = app_pod {
        let pod_name = metadata_name(pod);
        let container_name = format!("{release}-app");
        let exec_res = kubectl(
            runner,
            ctx_arg,
            &[
                "exec",
                "-n",
                &namespace,
                pod_name,
                "-c",
                &container_name,
                "--",
                "oneuptime",
                "doctor-check",
            ],
        );
        if exec_res.succeeded() {
            if let Some(json) = extract_marked_json(&exec_res.stdout) {
                host = json
                    .get("host")
                    .and_then(Value::as_str)
                    .filter(|h| !h.is_empty())
                    .map(str::to_string);
                let asked: Asked = Ok(Answer {
                    status: 200,
                    body: exec_res.stdout.clone(),
                    json: Some(json.clone()),
                });
                findings.extend(server_findings(Some(&asked), host.as_deref(), ""));
                findings.extend(products_findings(json.get("products"), host.as_deref()));
                skipped.extend(skipped_of(Some(&json)));
                server_answer = Some(json);
            } else {
                add_skipped(
                    &mut skipped,
                    "server-answer-unreadable",
                    Some("app"),
                    format!("Could not parse OneUptime's in-pod health check output from {pod_name}."),
                    Some(format!("Inspect app logs: kubectl -n {namespace} logs {pod_name} -c {container_name}")),
                );
            }
        } else if is_forbidden(&exec_res) {
            add_skipped(
                &mut skipped,
                "access-exec-refused",
                Some("app"),
                "Kubernetes refused kubectl exec into the app pod, so OneUptime's internal health checks could not run.".to_string(),
                Some("Grant pods/exec in this namespace to run OneUptime's internal health checks.".to_string()),
            );
        } else {
            add_skipped(
                &mut skipped,
                "server-exec-failed",
                Some("app"),
                format!(
                    "Could not run OneUptime's health check in pod {pod_name} ({}).",
                    kubectl_why(&exec_res)
                ),
                Some(format!(
                    "Check pod status: kubectl -n {namespace} describe pod {pod_name}"
                )),
            );
        }
    }

    // 10. --logs / --component error scanning
    if wants_logs {
        let mut checked_any = false;
        for pod in &ou_pods {
            let comp = component_of(pod, &release);
            if let Some(target_comp) = args.component.as_deref() {
                if comp != target_comp {
                    continue;
                }
            }
            checked_any = true;
            let pod_name = metadata_name(pod);
            let logs_res = kubectl(
                runner,
                ctx_arg,
                &[
                    "logs",
                    "-n",
                    &namespace,
                    pod_name,
                    &format!("--since={since}"),
                ],
            );
            if !logs_res.succeeded() {
                add_skipped(
                    &mut skipped,
                    "access-logs-refused",
                    Some(pod_name),
                    format!(
                        "Could not read logs for {pod_name} ({}).",
                        kubectl_why(&logs_res)
                    ),
                    Some("Grant pods/log in this namespace.".to_string()),
                );
                continue;
            }
            let errors: Vec<String> = logs_res
                .stdout
                .lines()
                .filter(|line| is_error_log_line(line))
                .map(|line| one_line(line, 260))
                .collect();
            if !errors.is_empty() {
                let mut f = Finding::warn(
                    "component-log-errors",
                    format!(
                        "{comp} ({pod_name}) logged {} error {} in the last {since}.",
                        errors.len(),
                        if errors.len() == 1 { "line" } else { "lines" }
                    ),
                    format!(
                        "Inspect full logs: kubectl -n {namespace} logs {pod_name} --since={since}"
                    ),
                );
                f.component = Some(comp);
                f.details = errors.into_iter().take(LOG_ERRORS_SHOWN).collect();
                findings.push(f);
            } else {
                let mut f = Finding::ok(
                    "component-logs-clean",
                    format!("{comp} ({pod_name}) logged no errors in the last {since}."),
                );
                f.component = Some(comp);
                findings.push(f);
            }
        }
        if !checked_any {
            if let Some(target_comp) = args.component.as_deref() {
                findings.push(Finding::warn(
                    "component-not-found",
                    format!(
                        "No pod found for component \"{target_comp}\" in namespace {namespace}."
                    ),
                    format!("Check running pods with kubectl -n {namespace} get pods."),
                ));
            }
        }
    }

    let has_fix = findings.iter().any(|f| f.level == Level::Fix);
    let code = if has_fix {
        1
    } else if !skipped.is_empty() {
        2
    } else {
        0
    };

    let version = server_answer
        .as_ref()
        .and_then(|v| v.get("version"))
        .and_then(|v| v.get("current"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let report = Report {
        schema_version: 1,
        tool: "oneuptime-doctor",
        tool_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        version,
        checked_at: now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        target: Target {
            kind: "kubernetes",
            context: active_context,
            namespace: Some(namespace.clone()),
            release: Some(release.clone()),
            folder: None,
            host,
        },
        findings: findings
            .iter()
            .filter(|entry| entry.unchecked_count == 0)
            .map(report_finding_of)
            .collect(),
        skipped: skipped.clone(),
        summary: summary_of(&findings),
        exit_code: code,
    };

    if as_json {
        console.say(&report.to_json());
        return code;
    }

    if quiet {
        let lines = quiet_lines_of(&findings, &report.summary);
        if !lines.is_empty() {
            console.say(&lines.join("\n"));
        }
        return code;
    }

    console.say(&format!(
        "Checking OneUptime on Kubernetes (namespace {namespace}, release {release}):"
    ));
    let problems: Vec<&Finding> = findings
        .iter()
        .filter(|f| f.level == Level::Fix)
        .chain(findings.iter().filter(|f| f.level == Level::Warn))
        .collect();
    let notes: Vec<&Finding> = findings.iter().filter(|f| f.level == Level::Note).collect();
    let oks: Vec<&Finding> = if args.all {
        findings.iter().filter(|f| f.level == Level::Ok).collect()
    } else {
        Vec::new()
    };
    for entry in problems.iter().chain(notes.iter()).chain(oks.iter()) {
        console.say(&entry.text());
    }
    for item in &skipped {
        console.say(&format!("  ! Skipped ({}): {}", item.id, item.title));
        if let Some(fix) = &item.fix {
            console.say(&format!("      Fix: {fix}"));
        }
    }
    console.say("");
    console.say(&report.summary);
    if !problems.is_empty() || !skipped.is_empty() {
        console.say(&format!(
            "The Kubernetes guide has more: {KUBERNETES_DOCS_URL}"
        ));
    }
    code
}

#[allow(clippy::too_many_arguments)]
fn emit_stopped(
    args: &KubernetesDoctorArgs,
    console: &mut Console<'_>,
    now: DateTime<Utc>,
    context: Option<String>,
    namespace: Option<String>,
    release: Option<String>,
    findings: Vec<Finding>,
    skipped: Vec<Skipped>,
    code: i32,
) -> i32 {
    let summary = summary_of(&findings);
    if args.json {
        let report = Report {
            schema_version: 1,
            tool: "oneuptime-doctor",
            tool_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            version: None,
            checked_at: now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
            target: Target {
                kind: "kubernetes",
                context,
                namespace,
                release,
                folder: None,
                host: None,
            },
            findings: findings.iter().map(report_finding_of).collect(),
            skipped,
            summary,
            exit_code: code,
        };
        console.say(&report.to_json());
    } else {
        for entry in &findings {
            console.say(&entry.text());
        }
    }
    code
}

/// Runs Kubernetes doctor against the host `kubectl`.
pub async fn main(args: &KubernetesDoctorArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    run(args, &mut console, &crate::runner::SystemRunner, Utc::now()).await
}
