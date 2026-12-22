use super::*;

// ---------------------------------------------------------------------------
// The rules, kind by kind
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub(super) struct Clock {
    pub(super) observed_at: i64,
    // How old the object was when it was observed; None when unknown (Infinity).
    pub(super) age: Option<i64>,
}

impl Clock {
    /// `clock.age < KUBERNETES_HEALTH_GRACE_MS`: young enough to be still starting.
    pub(super) fn is_starting(self) -> bool {
        self.age.is_some_and(|age| age < KUBERNETES_HEALTH_GRACE_MS)
    }

    /// When the object was created, when that is known.
    pub(super) fn created_at(self) -> Option<i64> {
        self.age.map(|age| self.observed_at - age)
    }
}

/// `clockOf`: the row's `lastSeenAt`, else `now`, and its age then.
pub(super) fn clock_of(row: &HealthRow, now: DateTime<Utc>) -> Clock {
    let observed_at = ms(row.last_seen_at.unwrap_or(now));
    Clock {
        observed_at,
        age: row
            .resource_creation_timestamp
            .map(|created_at| observed_at - ms(created_at)),
    }
}

pub(super) fn healthy(status: HealthText, tone: Tone) -> HealthAssessment {
    HealthAssessment {
        severity: None,
        status,
        tone,
        reasons: Vec::new(),
        message: None,
        since: None,
        container: None,
    }
}

/// `worse`: the worse of two severities.
pub(super) fn worse(a: Option<Severity>, b: Option<Severity>) -> Option<Severity> {
    if a == Some(Severity::Critical) || b == Some(Severity::Critical) {
        Some(Severity::Critical)
    } else {
        a.or(b)
    }
}

pub(super) fn severity_rank(severity: Option<Severity>) -> u8 {
    match severity {
        Some(Severity::Critical) => 2,
        Some(Severity::Warning) => 1,
        None => 0,
    }
}

/// `withStorage`: an object's verdict with its disk's. The disk leads when it is
/// the worse (a Ready node almost out of disk reads "Disk almost full"), and
/// otherwise adds its reasons after the object's own.
pub(super) fn with_storage(
    assessment: HealthAssessment,
    storage: Option<StorageVerdict>,
) -> HealthAssessment {
    let Some(storage) = storage else {
        return assessment;
    };
    let severity = if storage.level == StorageUsageLevel::Critical {
        Severity::Critical
    } else {
        Severity::Warning
    };
    if severity_rank(Some(severity)) > severity_rank(assessment.severity) {
        let mut reasons = storage.reasons;
        reasons.extend(assessment.reasons);
        return HealthAssessment {
            severity: Some(severity),
            status: storage.status,
            tone: if severity == Severity::Critical {
                Tone::Danger
            } else {
                Tone::Warning
            },
            reasons,
            ..assessment
        };
    }
    let mut reasons = assessment.reasons;
    reasons.extend(storage.reasons);
    HealthAssessment {
        reasons,
        ..assessment
    }
}

/// `getKubernetesLastRestartReason`: how a container's previous run ended, as a
/// list says it under its state ("Last restart: Error, exit code 2"). An OOM
/// kill's code and a clean exit's add nothing to the word.
pub fn last_restart_reason(reason: &str, exit_code: Option<f64>) -> HealthText {
    match exit_code {
        Some(code) if reason != "OOMKilled" && code != 0.0 => HealthText::with_values(
            REASON_LAST_RESTART_WITH_CODE,
            [
                ("reason", reason.to_string()),
                ("code", number_to_string(code)),
            ],
        ),
        _ => HealthText::with_values(REASON_LAST_RESTART, [("reason", reason.to_string())]),
    }
}

pub(super) fn last_restart_of(container: &ContainerStatus<'_>) -> HealthText {
    last_restart_reason(
        container.last_termination_reason,
        container.last_termination_exit_code,
    )
}

/// `endedReason`: how a container's own run ended, in Kubernetes' word with its
/// exit code when that says more ("Error, exit code 1").
pub(super) fn ended_reason(word: &str, exit_code: Option<f64>) -> HealthText {
    match exit_code {
        Some(code) if code != 0.0 && !word.ends_with("OOMKilled") => HealthText::with_values(
            REASON_ENDED_WITH_CODE,
            [
                ("reason", word.to_string()),
                ("code", number_to_string(code)),
            ],
        ),
        _ => as_written(word),
    }
}

/// A container that ended for a reason other than completing its work.
pub(super) fn ended_badly(container: &ContainerStatus<'_>) -> bool {
    container.state == "terminated"
        && !container.reason.is_empty()
        && container.reason != "Completed"
}

/// The pod's phase: the column, else its status's.
pub(super) fn pod_phase<'a>(row: &'a HealthRow, status: Option<&'a Object>) -> &'a str {
    match row.phase.as_deref() {
        Some(phase) if !phase.is_empty() => phase,
        _ => read_string(status, "phase"),
    }
}

/// `assessKubernetesPod`.
pub fn assess_pod(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let status = as_object(row.status.as_ref());
    let phase = pod_phase(row, status);
    let containers = read_container_statuses(status, "containerStatuses");
    let init_containers = read_container_statuses(status, "initContainerStatuses");
    let conditions = read_conditions(status);
    let pod_reason = read_string(status, "reason");
    let pod_message = read_string(status, "message");
    let workload = pod_workload(row);
    let created_at = row.resource_creation_timestamp.map(ms);

    if phase == "Succeeded" {
        return healthy(text(STATUS_COMPLETED), Tone::Neutral);
    }

    // A container that cannot run says the most: why the pod is broken, in
    // Kubernetes' own word, and how its previous run ended.
    let failing_init = init_containers.iter().find(|container| {
        (container.state == "waiting" && is_failing_wait_reason(container.reason))
            || ended_badly(container)
    });
    let failing = containers
        .iter()
        .find(|container| container.state == "waiting" && is_failing_wait_reason(container.reason));

    if phase != "Failed" {
        if let Some(container) = failing.or(failing_init) {
            let word = if failing.is_some() {
                container.reason.to_string()
            } else {
                format!("Init:{}", container.reason)
            };
            // A failed init container ended rather than waits: say how.
            let mut reasons = vec![if container.state == "terminated" {
                ended_reason(&word, container.exit_code)
            } else {
                as_written(&word)
            }];
            if !container.last_termination_reason.is_empty() {
                reasons.push(last_restart_of(container));
            }
            return HealthAssessment {
                severity: Some(Severity::Critical),
                status: as_written(&word),
                tone: Tone::Danger,
                reasons,
                message: non_empty(container.message),
                // Since it stopped being ready, else since its last run ended,
                // else since it was created.
                since: since_of(&[
                    not_ready_since_of(&conditions),
                    container.last_terminated_at,
                    created_at,
                ]),
                container: non_empty(container.name),
            };
        }
    }

    if phase == "Failed" {
        let evicted = pod_reason == "Evicted";
        // When it failed: its Ready condition turned False then, and a
        // container's last run ended then. A pod whose controller replaced it
        // long ago is history; a Job's pods are the Job's.
        let ready = find_condition(&conditions, "Ready");
        let failed_at = ready
            .and_then(|ready| ready.last_transition_time)
            .or_else(|| {
                containers
                    .iter()
                    .filter_map(|container| container.last_terminated_at)
                    .max()
            });
        let is_recent =
            failed_at.is_some_and(|at| clock.observed_at - at <= KUBERNETES_HEALTH_RECENT_MS);
        let failed_container = containers.iter().find(|container| ended_badly(container));
        let mut reasons = vec![text(if evicted {
            REASON_EVICTED
        } else {
            REASON_FAILED
        })];
        if let (false, Some(failed)) = (evicted, failed_container) {
            reasons.push(ended_reason(failed.reason, failed.exit_code));
        }
        let is_jobs = workload
            .as_ref()
            .is_some_and(|workload| workload.kind == "Job");
        let severity = (is_recent && !is_jobs).then_some(Severity::Warning);
        return HealthAssessment {
            severity,
            status: text(if evicted {
                STATUS_EVICTED
            } else {
                STATUS_FAILED
            }),
            // As Needs attention colours it: to look at, or history.
            tone: if severity.is_some() {
                Tone::Warning
            } else {
                Tone::Neutral
            },
            reasons,
            message: first_non_empty(&[
                pod_message,
                failed_container.map_or("", |container| container.message),
            ]),
            since: failed_at,
            container: failed_container.and_then(|container| non_empty(container.name)),
        };
    }

    if phase == "Pending" {
        let scheduled = find_condition(&conditions, "PodScheduled");
        let unschedulable = scheduled.is_some_and(|scheduled| {
            scheduled.status == "False" && scheduled.reason == "Unschedulable"
        });
        let waiting = init_containers
            .iter()
            .chain(containers.iter())
            .find(|container| container.state == "waiting" && !container.reason.is_empty());
        let still_starting = clock.is_starting();
        let reasons = if unschedulable {
            vec![text(REASON_CANNOT_BE_SCHEDULED)]
        } else if let Some(waiting) = waiting {
            vec![as_written(waiting.reason)]
        } else {
            vec![text(REASON_PENDING)]
        };
        let own_message = if unschedulable {
            scheduled.map_or("", |scheduled| scheduled.message)
        } else {
            waiting.map_or("", |waiting| waiting.message)
        };
        return HealthAssessment {
            severity: (!still_starting).then_some(Severity::Warning),
            status: text(STATUS_PENDING),
            tone: Tone::Warning,
            reasons: if still_starting { Vec::new() } else { reasons },
            message: first_non_empty(&[own_message, pod_message]),
            // Pending since the scheduler gave up on it, else since it was made.
            since: since_of(&[
                if unschedulable {
                    scheduled.and_then(|scheduled| scheduled.last_transition_time)
                } else {
                    None
                },
                created_at,
            ]),
            container: waiting.and_then(|waiting| non_empty(waiting.name)),
        };
    }

    if phase == "Running" {
        let not_ready: Vec<&ContainerStatus<'_>> = containers
            .iter()
            .filter(|container| !container.ready)
            .collect();
        let ready = find_condition(&conditions, "Ready");
        let not_ready_since = match ready {
            Some(ready) if ready.status != "True" => {
                ready.last_transition_time.or_else(|| clock.created_at())
            }
            _ => None,
        };
        let not_ready_long = !not_ready.is_empty()
            && match not_ready_since {
                None => !clock.is_starting(),
                Some(since) => clock.observed_at - since >= KUBERNETES_HEALTH_GRACE_MS,
            };

        // A container that died just now and is being restarted.
        let just_ended = containers.iter().find(|container| ended_badly(container));
        // A container the kernel killed for its memory limit within the hour.
        let oom_killed = containers.iter().find(|container| {
            container.last_termination_reason == "OOMKilled"
                && container
                    .last_terminated_at
                    .is_some_and(|at| clock.observed_at - at <= KUBERNETES_HEALTH_RECENT_MS)
        });

        let mut reasons = Vec::new();
        if let Some(ended) = just_ended {
            reasons.push(ended_reason(ended.reason, ended.exit_code));
        } else if not_ready_long {
            reasons.push(text(REASON_NOT_READY));
        }
        if let Some(killed) = oom_killed {
            reasons.push(last_restart_of(killed));
        }

        if !reasons.is_empty() {
            let status = match just_ended {
                Some(ended) => as_written(ended.reason),
                None if !not_ready.is_empty() => text(STATUS_NOT_READY),
                None => text(STATUS_RUNNING),
            };
            let about = just_ended
                .or(if not_ready_long {
                    not_ready.first().copied()
                } else {
                    None
                })
                .or(oom_killed);
            return HealthAssessment {
                severity: Some(Severity::Warning),
                status,
                tone: if just_ended.is_some() || !not_ready.is_empty() {
                    Tone::Warning
                } else {
                    Tone::Positive
                },
                reasons,
                message: first_non_empty(&[
                    just_ended.map_or("", |ended| ended.message),
                    if not_ready_long {
                        ready.map_or("", |ready| ready.message)
                    } else {
                        ""
                    },
                ]),
                since: if just_ended.is_some() || not_ready_long {
                    not_ready_since
                } else {
                    oom_killed.and_then(|killed| killed.last_terminated_at)
                },
                container: about.and_then(|container| non_empty(container.name)),
            };
        }

        return if not_ready.is_empty() {
            healthy(text(STATUS_RUNNING), Tone::Positive)
        } else {
            healthy(text(STATUS_NOT_READY), Tone::Warning)
        };
    }

    if phase == "Unknown" {
        return HealthAssessment {
            severity: Some(Severity::Warning),
            status: text(STATUS_UNKNOWN),
            tone: Tone::Warning,
            reasons: vec![text(REASON_UNKNOWN_STATE)],
            message: non_empty(pod_message),
            since: not_ready_since_of(&conditions),
            container: None,
        };
    }

    healthy(text(STATUS_NO_DATA), Tone::Neutral)
}

/// `assessKubernetesContainer`: one container of a pod, for its own page - its
/// waiting or terminated reason in Kubernetes' own word, its exit code, how its
/// last run ended and since when, and its restarts. `is_init` is whether the page
/// knows it for an init container (`None`: the main containers are looked in
/// first). `None` when the pod does not report the container.
pub fn assess_container(
    row: &HealthRow,
    name: &str,
    is_init: Option<bool>,
    now: DateTime<Utc>,
) -> Option<ContainerAssessment> {
    let status = as_object(row.status.as_ref());
    let named = |key: &str| {
        read_container_statuses(status, key)
            .into_iter()
            .find(|candidate| candidate.name == name)
    };
    let from_init = if is_init == Some(false) {
        None
    } else {
        named("initContainerStatuses")
    };
    let from_main = if is_init == Some(true) {
        None
    } else {
        named("containerStatuses")
    };
    let (found, found_in_init) = match (is_init, from_main, from_init) {
        (Some(true), _, init) => (init?, true),
        (_, Some(main), _) => (main, false),
        (_, None, init) => (init?, true),
    };

    let clock = clock_of(row, now);
    let conditions = read_conditions(status);
    let created_at = row.resource_creation_timestamp.map(ms);

    let last_termination = (!found.last_termination_reason.is_empty()).then(|| LastTermination {
        reason: found.last_termination_reason.to_string(),
        exit_code: found.last_termination_exit_code,
        at: found.last_terminated_at,
    });
    let base = |severity: Option<Severity>,
                status: HealthText,
                tone: Tone,
                reasons: Vec<HealthText>,
                message: Option<String>,
                since: Option<i64>| ContainerAssessment {
        container: found.name.to_string(),
        is_init: found_in_init,
        restarts: found.restart_count,
        ready: found.ready,
        state: found.state.to_string(),
        exit_code: found.exit_code,
        last_termination: last_termination.clone(),
        severity,
        status,
        tone,
        reasons,
        message,
        since,
    };

    // A run that ended in the last hour for its memory says so.
    let is_recent_oom_kill = found.last_termination_reason == "OOMKilled"
        && found
            .last_terminated_at
            .is_some_and(|at| clock.observed_at - at <= KUBERNETES_HEALTH_RECENT_MS);

    if found.state == "waiting" && is_failing_wait_reason(found.reason) {
        let mut reasons = vec![as_written(found.reason)];
        if !found.last_termination_reason.is_empty() {
            reasons.push(last_restart_of(&found));
        }
        return Some(base(
            Some(Severity::Critical),
            as_written(found.reason),
            Tone::Danger,
            reasons,
            non_empty(found.message),
            since_of(&[
                not_ready_since_of(&conditions),
                found.last_terminated_at,
                created_at,
            ]),
        ));
    }

    if found.state == "waiting" {
        // ContainerCreating, PodInitializing: starting, in Kubernetes' word.
        let status = if found.reason.is_empty() {
            text(STATUS_PENDING)
        } else {
            as_written(found.reason)
        };
        return Some(base(
            None,
            status,
            Tone::Warning,
            Vec::new(),
            non_empty(found.message),
            None,
        ));
    }

    if found.state == "terminated" {
        if found.reason.is_empty() || found.reason == "Completed" {
            return Some(base(
                None,
                text(STATUS_COMPLETED),
                Tone::Neutral,
                Vec::new(),
                None,
                None,
            ));
        }
        let ended = ended_reason(found.reason, found.exit_code);
        return Some(base(
            Some(Severity::Warning),
            ended.clone(),
            Tone::Danger,
            vec![ended],
            non_empty(found.message),
            not_ready_since_of(&conditions),
        ));
    }

    if !found.ready {
        let ready = find_condition(&conditions, "Ready");
        let not_ready_since = not_ready_since_of(&conditions);
        let is_long = match not_ready_since {
            None => !clock.is_starting(),
            Some(since) => clock.observed_at - since >= KUBERNETES_HEALTH_GRACE_MS,
        };
        let mut reasons = if is_long {
            vec![text(REASON_NOT_READY)]
        } else {
            Vec::new()
        };
        if is_recent_oom_kill {
            reasons.push(last_restart_of(&found));
        }
        let severity = (!reasons.is_empty()).then_some(Severity::Warning);
        return Some(base(
            severity,
            text(STATUS_NOT_READY),
            Tone::Warning,
            reasons,
            if is_long {
                ready.and_then(|ready| non_empty(ready.message))
            } else {
                None
            },
            if is_long { not_ready_since } else { None },
        ));
    }

    if is_recent_oom_kill {
        return Some(base(
            Some(Severity::Warning),
            text(STATUS_RUNNING),
            Tone::Positive,
            vec![last_restart_of(&found)],
            None,
            found.last_terminated_at,
        ));
    }

    Some(base(
        None,
        text(STATUS_RUNNING),
        Tone::Positive,
        Vec::new(),
        None,
        None,
    ))
}

/// `assessKubernetesNode`: its conditions and, from a fresh reading, its disks.
pub fn assess_node(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    with_storage(
        assess_node_state(row),
        assess_kubernetes_node_storage(
            row.kind.as_deref(),
            &row.storage,
            clock_of(row, now).observed_at,
        ),
    )
}

/// What a node's conditions say about it: ready, reachable, under pressure.
pub(super) fn assess_node_state(row: &HealthRow) -> HealthAssessment {
    let status = as_object(row.status.as_ref());
    let spec = as_object(row.spec.as_ref());
    let conditions = read_conditions(status);
    let ready = find_condition(&conditions, "Ready");
    let network = find_condition(&conditions, "NetworkUnavailable");
    let is_cordoned = read_boolean(spec, "unschedulable");
    let network_unavailable = network.is_some_and(|network| network.status == "True");

    let not_ready =
        row.is_ready == Some(false) || ready.is_some_and(|ready| ready.status != "True");

    if not_ready {
        // Unknown is a node that stopped talking to the API server: crashed,
        // powered off or cut off, which Kubernetes taints unreachable. False is a
        // kubelet that says it is unwell.
        let is_unreachable = ready.is_some_and(|ready| ready.status == "Unknown");
        let mut reasons = vec![text(if is_unreachable {
            REASON_UNREACHABLE
        } else {
            REASON_NOT_READY
        })];
        if network_unavailable {
            reasons.push(text(REASON_NETWORK_UNAVAILABLE));
        }
        return HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(if is_unreachable {
                STATUS_UNREACHABLE
            } else {
                STATUS_NOT_READY
            }),
            tone: Tone::Danger,
            reasons,
            message: ready.and_then(|ready| non_empty(ready.message)),
            since: ready.and_then(|ready| ready.last_transition_time),
            container: None,
        };
    }

    if let Some(network) = network.filter(|_| network_unavailable) {
        return HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(REASON_NETWORK_UNAVAILABLE),
            tone: Tone::Danger,
            reasons: vec![text(REASON_NETWORK_UNAVAILABLE)],
            message: non_empty(network.message),
            since: network.last_transition_time,
            container: None,
        };
    }

    let pressures: Vec<(&str, &str)> = [
        (
            REASON_MEMORY_PRESSURE,
            "MemoryPressure",
            row.has_memory_pressure,
        ),
        (REASON_DISK_PRESSURE, "DiskPressure", row.has_disk_pressure),
        (REASON_PID_PRESSURE, "PIDPressure", row.has_pid_pressure),
    ]
    .into_iter()
    .filter(|(_, condition_type, flag)| {
        *flag == Some(true)
            || find_condition(&conditions, condition_type)
                .is_some_and(|condition| condition.status == "True")
    })
    .map(|(word, condition_type, _)| (word, condition_type))
    .collect();

    if let Some((word, condition_type)) = pressures.first().copied() {
        let condition = find_condition(&conditions, condition_type);
        return HealthAssessment {
            severity: Some(Severity::Warning),
            status: text(word),
            tone: Tone::Warning,
            reasons: pressures.iter().map(|(word, _)| text(word)).collect(),
            message: condition.and_then(|condition| non_empty(condition.message)),
            since: condition.and_then(|condition| condition.last_transition_time),
            container: None,
        };
    }

    if is_cordoned {
        return healthy(text(STATUS_SCHEDULING_DISABLED), Tone::Neutral);
    }

    if row.is_ready == Some(true) || ready.is_some_and(|ready| ready.status == "True") {
        return healthy(text(STATUS_READY), Tone::Positive);
    }

    healthy(text(STATUS_NO_DATA), Tone::Neutral)
}

/// `replicaFailureOf`: its controller could not create its pods (a ReplicaFailure
/// condition, as a Deployment and a DeploymentConfig report it).
pub(super) fn replica_failure_of<'a>(conditions: &[Condition<'a>]) -> Option<Condition<'a>> {
    conditions
        .iter()
        .find(|condition| {
            condition.condition_type == "ReplicaFailure" && condition.status == "True"
        })
        .copied()
}

pub(super) fn cannot_create_pods(failure: &Condition<'_>) -> HealthText {
    let reason = if failure.reason.is_empty() {
        failure.condition_type
    } else {
        failure.reason
    };
    HealthText::with_values(REASON_CANNOT_CREATE_PODS, [("reason", reason.to_string())])
}

/// `withReplicaFailure`: a shortfall's verdict with the reason its pods are
/// missing, when the controller says it could not create them.
pub(super) fn with_replica_failure(
    assessment: HealthAssessment,
    failure: Option<Condition<'_>>,
) -> HealthAssessment {
    let Some(failure) = failure.filter(|_| assessment.severity.is_some()) else {
        return assessment;
    };
    let mut reasons = assessment.reasons;
    reasons.push(cannot_create_pods(&failure));
    HealthAssessment {
        reasons,
        message: either_message(assessment.message, non_empty(failure.message)),
        since: assessment.since.or(failure.last_transition_time),
        ..assessment
    }
}

/// `assessReplicaShortfall`: replicas short of the ones wanted. All of them gone is
/// critical once the workload has had time to start; some of them, a warning -
/// unless a rollout under way explains it.
pub(super) fn assess_replica_shortfall(
    have: f64,
    want: f64,
    clock: Clock,
    is_rolling_out: bool,
    shortfall: HealthText,
    healthy_status: HealthText,
) -> HealthAssessment {
    if have >= want {
        return healthy(healthy_status, Tone::Positive);
    }
    let still_starting = clock.is_starting();
    if have <= 0.0 && !still_starting {
        return HealthAssessment {
            severity: Some(Severity::Critical),
            status: shortfall.clone(),
            tone: Tone::Danger,
            reasons: vec![shortfall],
            message: None,
            since: None,
            container: None,
        };
    }
    if is_rolling_out || still_starting {
        return healthy(text(STATUS_ROLLING_OUT), Tone::Neutral);
    }
    HealthAssessment {
        severity: Some(Severity::Warning),
        status: shortfall.clone(),
        tone: Tone::Warning,
        reasons: vec![shortfall],
        message: None,
        since: None,
        container: None,
    }
}

pub(super) fn available_of(available: f64, desired: f64) -> HealthText {
    HealthText::with_values(
        REASON_AVAILABLE_OF,
        [
            ("available", number_to_string(available)),
            ("desired", number_to_string(desired)),
        ],
    )
}

/// `assessKubernetesDeployment`.
pub fn assess_deployment(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let spec = as_object(row.spec.as_ref());
    let status = as_object(row.status.as_ref());
    let desired = read_number(spec, "replicas");
    let available = read_number(status, "availableReplicas").unwrap_or(0.0);
    let conditions = read_conditions(status);
    let progressing = find_condition(&conditions, "Progressing");
    let replica_failure = replica_failure_of(&conditions);

    let Some(desired) = desired else {
        return healthy(text(STATUS_NO_DATA), Tone::Neutral);
    };

    // Past its progress deadline: Kubernetes itself gave up waiting.
    if let Some(progressing) = progressing.filter(|progressing| {
        progressing.status == "False" && progressing.reason == "ProgressDeadlineExceeded"
    }) {
        let mut reasons = vec![text(REASON_ROLLOUT_STUCK)];
        if available < desired {
            reasons.push(available_of(available, desired));
        }
        // Often why it is stuck: its new pods could not be created.
        if let Some(failure) = &replica_failure {
            reasons.push(cannot_create_pods(failure));
        }
        return HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(STATUS_ROLLOUT_STUCK),
            tone: Tone::Danger,
            reasons,
            message: first_non_empty(&[
                progressing.message,
                replica_failure.map_or("", |failure| failure.message),
            ]),
            // When Kubernetes gave up on it.
            since: progressing.last_transition_time,
            container: None,
        };
    }

    if desired == 0.0 {
        return healthy(text(STATUS_SCALED_TO_ZERO), Tone::Neutral);
    }

    let is_paused = read_boolean(spec, "paused");
    // A new ReplicaSet is being rolled out until Kubernetes reports
    // NewReplicaSetAvailable; its deadline turns a stuck one critical.
    let is_rolling_out = progressing.is_some_and(|progressing| {
        progressing.status == "True" && progressing.reason == "ReplicaSetUpdated"
    });

    // Every replica available, the new ones still replacing the old: it is
    // rolling out, which "Available" would hide.
    if is_rolling_out && available >= desired {
        return healthy(text(STATUS_ROLLING_OUT), Tone::Neutral);
    }

    with_replica_failure(
        assess_replica_shortfall(
            available,
            desired,
            clock,
            is_rolling_out,
            available_of(available, desired),
            text(if is_paused {
                STATUS_PAUSED
            } else {
                STATUS_AVAILABLE
            }),
        ),
        replica_failure,
    )
}

/// `assessKubernetesStatefulSet`.
pub fn assess_stateful_set(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let spec = as_object(row.spec.as_ref());
    let status = as_object(row.status.as_ref());
    let ready = read_number(status, "readyReplicas").unwrap_or(0.0);
    let current_revision = read_string(status, "currentRevision");
    let update_revision = read_string(status, "updateRevision");

    let Some(desired) = read_number(spec, "replicas") else {
        return healthy(text(STATUS_NO_DATA), Tone::Neutral);
    };
    if desired == 0.0 {
        return healthy(text(STATUS_SCALED_TO_ZERO), Tone::Neutral);
    }

    assess_replica_shortfall(
        ready,
        desired,
        clock,
        // An update replaces the pods one at a time, each briefly not ready.
        !current_revision.is_empty()
            && !update_revision.is_empty()
            && current_revision != update_revision,
        HealthText::with_values(
            REASON_READY_OF,
            [
                ("ready", number_to_string(ready)),
                ("desired", number_to_string(desired)),
            ],
        ),
        text(STATUS_READY),
    )
}

/// `assessKubernetesDaemonSet`.
pub fn assess_daemon_set(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let status = as_object(row.status.as_ref());
    let desired = read_number(status, "desiredNumberScheduled").unwrap_or(0.0);
    let ready = read_number(status, "numberReady").unwrap_or(0.0);
    let misscheduled = read_number(status, "numberMisscheduled").unwrap_or(0.0);
    let updated = read_number(status, "updatedNumberScheduled");

    if desired == 0.0 {
        return if misscheduled > 0.0 {
            HealthAssessment {
                severity: Some(Severity::Warning),
                status: text(STATUS_NO_NODES),
                tone: Tone::Warning,
                reasons: vec![plural(REASON_MISSCHEDULED, misscheduled)],
                message: None,
                since: None,
                container: None,
            }
        } else {
            healthy(text(STATUS_NO_NODES), Tone::Neutral)
        };
    }

    let assessment = assess_replica_shortfall(
        ready,
        desired,
        clock,
        updated.is_some_and(|updated| updated < desired),
        HealthText::with_values(
            REASON_READY_ON_NODES,
            [
                ("ready", number_to_string(ready)),
                ("desired", number_to_string(desired)),
            ],
        ),
        text(STATUS_READY),
    );

    if misscheduled <= 0.0 {
        return assessment;
    }

    let mut reasons = assessment.reasons;
    reasons.push(plural(REASON_MISSCHEDULED, misscheduled));
    HealthAssessment {
        severity: worse(assessment.severity, Some(Severity::Warning)),
        tone: if assessment.tone == Tone::Danger {
            Tone::Danger
        } else {
            Tone::Warning
        },
        reasons,
        ..assessment
    }
}

/// `assessKubernetesJob`.
pub fn assess_job(row: &HealthRow) -> HealthAssessment {
    let status = as_object(row.status.as_ref());
    let conditions = read_conditions(status);
    let failed = conditions
        .iter()
        .find(|condition| condition.condition_type == "Failed" && condition.status == "True");

    if let Some(failed) = failed {
        let mut reasons = vec![text(REASON_FAILED)];
        if !failed.reason.is_empty() {
            reasons.push(as_written(failed.reason));
        }
        return HealthAssessment {
            severity: Some(Severity::Warning),
            status: text(STATUS_FAILED),
            tone: Tone::Warning,
            reasons,
            message: non_empty(failed.message),
            since: failed.last_transition_time,
            container: None,
        };
    }

    let complete = conditions
        .iter()
        .any(|condition| condition.condition_type == "Complete" && condition.status == "True");
    if complete {
        return healthy(text(STATUS_COMPLETED), Tone::Neutral);
    }

    if read_number(status, "active").unwrap_or(0.0) > 0.0 {
        return healthy(text(STATUS_RUNNING), Tone::Positive);
    }

    healthy(text(STATUS_PENDING), Tone::Neutral)
}

/// `assessKubernetesCronJob`: a CronJob on its own (see
/// [`assess_cron_job_with_runs`] for its newest run).
pub fn assess_cron_job(row: &HealthRow) -> HealthAssessment {
    let spec = as_object(row.spec.as_ref());
    let status = as_object(row.status.as_ref());
    if read_boolean(spec, "suspend") {
        return healthy(text(STATUS_SUSPENDED), Tone::Neutral);
    }
    if read_number(status, "activeCount").unwrap_or(0.0) > 0.0 {
        return healthy(text(STATUS_RUNNING), Tone::Positive);
    }
    healthy(text(STATUS_SCHEDULED), Tone::Positive)
}

/// `assessKubernetesVolumeClaim`: a bound claim is fine until its disk is nearly
/// full, by a reading a running pod reported lately.
pub fn assess_volume_claim(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let phase = read_string(as_object(row.status.as_ref()), "phase");

    match phase {
        "Lost" => HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(STATUS_LOST),
            tone: Tone::Danger,
            reasons: vec![text(REASON_VOLUME_LOST)],
            message: None,
            since: None,
            container: None,
        },
        "Pending" => {
            let still_starting = clock.is_starting();
            HealthAssessment {
                severity: (!still_starting).then_some(Severity::Warning),
                status: text(STATUS_PENDING),
                tone: Tone::Warning,
                reasons: if still_starting {
                    Vec::new()
                } else {
                    vec![text(REASON_WAITING_FOR_VOLUME)]
                },
                message: None,
                since: None,
                container: None,
            }
        }
        "Bound" => with_storage(
            healthy(text(STATUS_BOUND), Tone::Positive),
            assess_kubernetes_volume_claim_storage(
                row.kind.as_deref(),
                &row.storage,
                clock.observed_at,
            ),
        ),
        "" => healthy(text(STATUS_NO_DATA), Tone::Neutral),
        phase => healthy(as_written(phase), Tone::Neutral),
    }
}

/// `assessKubernetesVolume`.
pub fn assess_volume(row: &HealthRow) -> HealthAssessment {
    match read_string(as_object(row.status.as_ref()), "phase") {
        "Failed" => HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(STATUS_FAILED),
            tone: Tone::Danger,
            reasons: vec![text(REASON_RECLAIM_FAILED)],
            message: None,
            since: None,
            container: None,
        },
        "Bound" => healthy(text(STATUS_BOUND), Tone::Positive),
        "Available" => healthy(text(STATUS_AVAILABLE), Tone::Positive),
        "Released" => healthy(text(STATUS_RELEASED), Tone::Neutral),
        "Pending" => healthy(text(STATUS_PENDING), Tone::Warning),
        "" => healthy(text(STATUS_NO_DATA), Tone::Neutral),
        phase => healthy(as_written(phase), Tone::Neutral),
    }
}

/// `assessKubernetesAutoscaler`: an autoscaler that cannot read its metrics or
/// change its target holds the replica count wherever it is.
pub fn assess_autoscaler(row: &HealthRow) -> HealthAssessment {
    let spec = as_object(row.spec.as_ref());
    let status = as_object(row.status.as_ref());
    let conditions = read_conditions(status);
    let min_replicas = read_number(spec, "minReplicas").unwrap_or(1.0);
    let max_replicas = read_number(spec, "maxReplicas");
    let current = read_number(status, "currentReplicas");

    let stuck = conditions.iter().find(|condition| {
        (condition.condition_type == "ScalingActive" || condition.condition_type == "AbleToScale")
            && condition.status == "False"
            // A target scaled to zero switches scaling off on purpose.
            && condition.reason != "ScalingDisabled"
    });

    if let Some(stuck) = stuck {
        let reason = if stuck.reason.is_empty() {
            stuck.condition_type
        } else {
            stuck.reason
        };
        return HealthAssessment {
            severity: Some(Severity::Warning),
            status: text(STATUS_CANNOT_SCALE),
            tone: Tone::Warning,
            reasons: vec![HealthText::with_values(
                REASON_CANNOT_SCALE,
                [("reason", reason.to_string())],
            )],
            message: non_empty(stuck.message),
            since: None,
            container: None,
        };
    }

    if let (Some(max_replicas), Some(current)) = (max_replicas, current) {
        if max_replicas > min_replicas && current >= max_replicas {
            return HealthAssessment {
                severity: Some(Severity::Warning),
                status: text(STATUS_AT_MAXIMUM),
                tone: Tone::Warning,
                reasons: vec![plural(REASON_AT_MAXIMUM, max_replicas)],
                message: find_condition(&conditions, "ScalingLimited")
                    .and_then(|condition| non_empty(condition.message)),
                since: None,
                container: None,
            };
        }
    }

    healthy(text(STATUS_ACTIVE), Tone::Positive)
}

/// `DEPLOYMENT_CONFIG_ROLLOUT_ENDED_ON_PURPOSE`: a DeploymentConfig's rollout
/// someone cancelled (`oc rollout cancel`) or paused. Neither is a failure.
pub(super) fn deployment_config_rollout_ended_on_purpose(reason: &str) -> bool {
    matches!(reason, "RolloutCancelled" | "DeploymentConfigPaused")
}

/// `assessKubernetesDeploymentConfig`: an OpenShift DeploymentConfig, its rollout
/// as OpenShift's conditions say it, then its replicas.
pub fn assess_deployment_config(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let clock = clock_of(row, now);
    let spec = as_object(row.spec.as_ref());
    let status = as_object(row.status.as_ref());
    let desired = read_number(spec, "replicas").unwrap_or(0.0);
    let available = read_number(status, "availableReplicas").unwrap_or(0.0);
    let conditions = read_conditions(status);
    let progressing = find_condition(&conditions, "Progressing");
    let replica_failure = replica_failure_of(&conditions);
    let shortfall = available_of(available, desired);

    if read_boolean(spec, "paused") {
        return healthy(text(STATUS_PAUSED), Tone::Neutral);
    }

    if let Some(progressing) = progressing.filter(|progressing| {
        progressing.status == "False"
            && !progressing.reason.is_empty()
            && !deployment_config_rollout_ended_on_purpose(progressing.reason)
    }) {
        let is_past_deadline = progressing.reason == "ProgressDeadlineExceeded";
        let mut reasons = if is_past_deadline {
            vec![text(REASON_ROLLOUT_STUCK)]
        } else {
            vec![text(REASON_ROLLOUT_FAILED), as_written(progressing.reason)]
        };
        if desired > 0.0 && available < desired {
            reasons.push(shortfall);
        }
        if let Some(failure) = &replica_failure {
            reasons.push(cannot_create_pods(failure));
        }
        return HealthAssessment {
            severity: Some(Severity::Critical),
            status: text(if is_past_deadline {
                STATUS_ROLLOUT_STUCK
            } else {
                STATUS_ROLLOUT_FAILED
            }),
            tone: Tone::Danger,
            reasons,
            message: first_non_empty(&[
                progressing.message,
                replica_failure.map_or("", |failure| failure.message),
            ]),
            since: progressing.last_transition_time,
            container: None,
        };
    }

    if desired == 0.0 {
        return healthy(text(STATUS_SCALED_TO_ZERO), Tone::Neutral);
    }
    if available >= desired {
        return healthy(text(STATUS_AVAILABLE), Tone::Positive);
    }
    let has_had_time = !clock.is_starting();
    if available <= 0.0 && has_had_time {
        return with_replica_failure(
            HealthAssessment {
                severity: Some(Severity::Critical),
                status: shortfall.clone(),
                tone: Tone::Danger,
                reasons: vec![shortfall],
                message: None,
                since: None,
                container: None,
            },
            replica_failure,
        );
    }
    // Short, and its pods cannot be created: no rollout explains that.
    if replica_failure.is_some() && has_had_time {
        return with_replica_failure(
            HealthAssessment {
                severity: Some(Severity::Warning),
                status: shortfall.clone(),
                tone: Tone::Warning,
                reasons: vec![shortfall],
                message: None,
                since: None,
                container: None,
            },
            replica_failure,
        );
    }
    healthy(text(STATUS_ROLLING_OUT), Tone::Neutral)
}

/// `assessKubernetesNamespace`: Active, or Terminating while Kubernetes deletes
/// what is in it. One stuck says why, from the conditions the namespace controller
/// sets on it: it could not discover, read or delete its content (a failure, at
/// once), or resources or finalizers remain after the grace period. A finalizer an
/// operator put on the namespace itself holds it too.
pub fn assess_namespace(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    let status = as_object(row.status.as_ref());
    let phase = read_string(status, "phase");

    if phase != "Terminating" {
        return healthy(
            if phase == "Active" || phase.is_empty() {
                text(STATUS_ACTIVE)
            } else {
                as_written(phase)
            },
            Tone::Positive,
        );
    }

    let clock = clock_of(row, now);
    let conditions = read_conditions(status);
    let failures: Vec<&Condition<'_>> = conditions
        .iter()
        .filter(|condition| {
            condition.status == "True"
                && namespace_deletion_failure(condition.condition_type).is_some()
        })
        .collect();
    let waits: Vec<&Condition<'_>> = conditions
        .iter()
        .filter(|condition| {
            condition.status == "True"
                && namespace_deletion_wait(condition.condition_type).is_some()
        })
        .collect();
    // An operator's finalizer on the namespace itself, not the controller's.
    let finalizers: Vec<&str> = read_strings(as_object(row.spec.as_ref()), "finalizers")
        .into_iter()
        .filter(|finalizer| *finalizer != NAMESPACE_CONTROLLER_FINALIZER)
        .collect();

    let mut reasons: Vec<HealthText> = failures
        .iter()
        .filter_map(|condition| namespace_deletion_failure(condition.condition_type))
        .chain(
            waits
                .iter()
                .filter_map(|condition| namespace_deletion_wait(condition.condition_type)),
        )
        .map(text)
        .collect();
    let finalizers_said = waits
        .iter()
        .any(|condition| condition.condition_type == "NamespaceFinalizersRemaining");
    if !finalizers.is_empty() && !finalizers_said {
        if let Some(word) = namespace_deletion_wait("NamespaceFinalizersRemaining") {
            reasons.push(text(word));
        }
    }

    let since = conditions
        .iter()
        .filter(|condition| {
            namespace_deletion_failure(condition.condition_type).is_some()
                || namespace_deletion_wait(condition.condition_type).is_some()
        })
        .filter_map(|condition| condition.last_transition_time)
        .min();

    let is_stuck = !reasons.is_empty()
        && (!failures.is_empty()
            || since.is_some_and(|since| clock.observed_at - since >= KUBERNETES_HEALTH_GRACE_MS));

    if !is_stuck {
        return healthy(text(STATUS_TERMINATING), Tone::Warning);
    }

    // Kubernetes' own words for what holds it, each as it wrote it.
    let mut messages: Vec<String> = failures
        .iter()
        .chain(waits.iter())
        .map(|condition| condition.message)
        .filter(|message| !message.is_empty())
        .map(str::to_string)
        .collect();
    if messages.is_empty() && !finalizers.is_empty() {
        messages.push(finalizers.join(", "));
    }

    HealthAssessment {
        severity: Some(Severity::Warning),
        status: text(STATUS_TERMINATING),
        tone: Tone::Warning,
        reasons,
        message: (!messages.is_empty()).then(|| messages.join("; ")),
        since,
        container: None,
    }
}

/// `assessKubernetesResource`: any inventory row's verdict, by its kind. Kinds with
/// no rules of their own (a Service, a Route, OpenShift's operators) only say their
/// state.
pub fn assess_resource(row: &HealthRow, now: DateTime<Utc>) -> HealthAssessment {
    match row.kind.as_deref() {
        Some("Pod") => assess_pod(row, now),
        Some("Node") => assess_node(row, now),
        Some("Deployment") => assess_deployment(row, now),
        Some("StatefulSet") => assess_stateful_set(row, now),
        Some("DaemonSet") => assess_daemon_set(row, now),
        Some("Job") => assess_job(row),
        Some("CronJob") => assess_cron_job(row),
        Some("PersistentVolumeClaim") => assess_volume_claim(row, now),
        Some("PersistentVolume") => assess_volume(row),
        Some("HorizontalPodAutoscaler") => assess_autoscaler(row),
        Some("DeploymentConfig") => assess_deployment_config(row, now),
        Some("Namespace") => assess_namespace(row, now),
        _ => healthy(
            match row.phase.as_deref() {
                Some(phase) if !phase.is_empty() => as_written(phase),
                _ => text(STATUS_NO_DATA),
            },
            if row.is_ready == Some(false) {
                Tone::Warning
            } else {
                Tone::Neutral
            },
        ),
    }
}

/// `getKubernetesHealthSeverity`: what the ingest stores as the row's
/// `healthSeverity`, measured against the row's `lastSeenAt` (else `now`). A row
/// the rules cannot read is never flagged; it never fails the ingest.
pub fn health_severity(row: &HealthRow, now: DateTime<Utc>) -> Option<Severity> {
    assess_resource(row, now).severity
}
