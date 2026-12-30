//! Pod, node, migration job, PVC, autoscaling, chart, public-address, and log finding builders.

use super::*;

pub(super) struct CrashRead {
    pub(super) log: Option<String>,
    pub(super) log_why_not: Option<String>,
}

/// A container that stopped, as `crashCauseOf` reads it.
pub(super) struct Stopped<'a> {
    namespace: &'a str,
    pod: &'a str,
    container: &'a str,
    ended_seconds: Option<i64>,
    how: &'a str,
    termination_message: &'a str,
}

/// `crashCauseOf`: why a container stopped, as lines under its finding,
/// and its first error line, for the finding to quote.
pub(super) fn crash_cause_of(given: &Stopped<'_>, read: CrashRead) -> (Vec<String>, String) {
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
pub(super) struct PodSignals {
    pub(super) findings: Vec<Finding>,
    pub(super) nodes: Vec<String>,
}

/// `podSignalFindings`: what stops the namespace's pods, container by
/// container, as diagnose.sh's `check_pod_signals` finds it. `read_crash`
/// reads the log of a container's run before this one.
pub(super) fn pod_signal_findings(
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
                    format!("It gets no traffic until its readiness probe passes. Its log says why: kubectl -n {ns} logs {name}. OneUptime's pods are not ready until PostgreSQL answers them as they start, and later while PostgreSQL cannot be reached. They do not wait for ClickHouse or Valkey: when one of those does not answer, the log and OneUptime Health name it."),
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
pub(super) fn node_findings(nodes: Option<&Value>, pod_nodes: &[String]) -> Vec<Finding> {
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
pub(super) fn chart_version_of(image: &str) -> String {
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
pub(super) struct MigrateGiven<'a> {
    pub(super) now: DateTime<Utc>,
    pub(super) namespace: &'a str,
    pub(super) release: &'a str,
    pub(super) kubectl: &'a str,
    pub(super) context: Option<&'a str>,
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
pub(super) fn major_steps_of(refusal: &str) -> String {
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
pub(super) fn migrate_job_findings(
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
pub(super) fn claim_findings(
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
pub(super) fn autoscaling_findings(hpas: Option<&Value>) -> Vec<Finding> {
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
    let tls = match ou_http_kit::node_tls_config(ou_http_kit::CertificateCheck::of_process()) {
        Ok(tls) => tls,
        Err(message) => return failed("ERROR", message),
    };
    let client = match tls
        .onto(reqwest::Client::builder())
        .user_agent(crate::http::own_name())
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
pub(super) fn is_certificate_code(code: &str) -> bool {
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
pub(super) fn is_address_proof(value: &str) -> bool {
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
pub(super) struct LoggedError {
    pub(super) key: String,
    pub(super) text: String,
    pub(super) who: String,
}

/// `logErrorsOf`: the errors in a log read with `--timestamps`: how many,
/// and the last `most`, each with the time kubectl put before it, unless it
/// carries its own.
pub(super) fn log_errors_of(log: &str, most: usize, who: &str) -> (usize, Vec<LoggedError>) {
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
pub(super) struct LogRead {
    pub(super) container: String,
    pub(super) who: String,
    pub(super) previous: bool,
}

/// `logReadsOf`: the logs `--logs` reads of a pod: each container that ran
/// (init containers too), and the run a restart replaced, whose log says
/// why it stopped; not a container that waits to start and never ran.
pub(super) fn log_reads_of(pod: &Value) -> Vec<LogRead> {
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
