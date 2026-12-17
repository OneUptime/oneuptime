//! Node's `KubernetesHealth.test.ts`: the one set of rules the Overview's Needs
//! attention, the health pill, a part's page, the lists, the Topology and the ingest
//! (`healthSeverity`) all read. These pin every rule, both severities, the grace
//! windows that keep a starting object quiet, the time the rules measure against
//! (the snapshot's, never the clock), and how a cluster's findings fold pods into
//! their workloads and Jobs into their CronJobs.

use super::*;

// --- the time the rules measure against ---

#[test]
fn is_the_rows_own_last_seen_at_so_a_stored_verdict_and_a_page_agree() {
    let pending = pod()
        .phase("Pending")
        .containers([])
        .created_minutes_ago(3)
        .row();
    // Three minutes old when seen: still starting, whatever time it is now.
    assert_eq!(assess_pod(&pending, seen()).severity, None);
    assert_eq!(assess_pod(&pending, seen_plus(60)).severity, None);
    assert_eq!(
        assess_pod(&pending, seen_plus(60 * 24 * 365)).severity,
        None
    );
}

#[test]
fn falls_back_to_the_given_now_when_a_row_has_no_last_seen_at() {
    let pending = HealthRow {
        last_seen_at: None,
        ..pod()
            .phase("Pending")
            .containers([])
            .created_minutes_ago(3)
            .row()
    };
    assert_eq!(assess_pod(&pending, seen()).severity, None);
    assert_eq!(
        assess_pod(&pending, seen_plus(10)).severity,
        Some(Severity::Warning)
    );
}

#[test]
fn reads_timestamps_written_as_strings_as_well_as_dates() {
    // The row's own times arrive typed; the ones in its status are text.
    let from_strings = HealthRow {
        last_seen_at: iso(seen()).parse::<DateTime<Utc>>().ok(),
        ..pod()
            .phase("Pending")
            .containers([])
            .created_minutes_ago(30)
            .row()
    };
    assert_eq!(
        assess_pod(&from_strings, seen_plus(-600)).severity,
        Some(Severity::Warning)
    );
}

// --- a pod ---

#[test]
fn a_pod_that_runs_ready_needs_nothing() {
    let assessment = assess_pod(&pod().row(), seen());
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Running");
    assert_eq!(assessment.tone, Tone::Positive);
    assert!(assessment.reasons.is_empty());
}

#[test]
fn a_pod_that_completed_is_neutral_never_a_problem() {
    let assessment = assess_pod(
        &pod()
            .phase("Succeeded")
            .containers([container().terminated("Completed").ready(false)])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Completed");
    assert_eq!(assessment.tone, Tone::Neutral);
}

#[test]
fn a_pod_whose_container_waits_in_a_failing_reason_is_critical_in_kubernetes_own_word() {
    for reason in KUBERNETES_FAILING_WAIT_REASONS {
        let message = format!("the kubelet's words about {reason}");
        let assessment = assess_pod(
            &pod()
                .containers([container().ready(false).waiting(reason).message(&message)])
                .row(),
            seen(),
        );
        assert_eq!(assessment.severity, Some(Severity::Critical), "{reason}");
        assert_eq!(assessment.tone, Tone::Danger, "{reason}");
        assert_eq!(words(&assessment.status), reason);
        assert_eq!(reason_words(&assessment.reasons), [reason]);
        // Drawn as written in every language: a template with no words.
        assert_eq!(assessment.status.text, KUBERNETES_REASON_AS_WRITTEN);
        assert_eq!(assessment.message.as_deref(), Some(message.as_str()));
    }
}

#[test]
fn a_pod_in_crash_loop_back_off_says_how_its_last_run_ended() {
    let assessment = assess_pod(
        &pod()
            .containers([container()
                .ready(false)
                .waiting("CrashLoopBackOff")
                .restarts(14)
                .last_termination("OOMKilled", Some(137), &ago(1))])
            .row(),
        seen(),
    );
    assert_eq!(
        reason_words(&assessment.reasons),
        ["CrashLoopBackOff", "Last restart: OOMKilled"]
    );
}

#[test]
fn a_pod_names_the_exit_code_of_a_run_that_ended_in_an_error_not_of_an_oom_kill() {
    let assessment = assess_pod(
        &pod()
            .containers([container()
                .ready(false)
                .waiting("CrashLoopBackOff")
                .last_termination("Error", Some(1), &ago(1))])
            .row(),
        seen(),
    );
    assert_eq!(
        reason_words(&assessment.reasons),
        ["CrashLoopBackOff", "Last restart: Error, exit code 1"]
    );
}

#[test]
fn a_pod_waiting_in_container_creating_is_starting_not_failing() {
    let assessment = assess_pod(
        &pod()
            .phase("Pending")
            .containers([container().ready(false).waiting("ContainerCreating")])
            .created_minutes_ago(1)
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, None);
}

#[test]
fn a_pod_stuck_in_container_creating_past_five_minutes_needs_a_look_with_the_reason() {
    let assessment = assess_pod(
        &pod()
            .phase("Pending")
            .containers([container()
                .ready(false)
                .waiting("ContainerCreating")
                .message("")])
            .created_minutes_ago(20)
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(words(&assessment.status), "Pending");
    assert_eq!(reason_words(&assessment.reasons), ["ContainerCreating"]);
}

#[test]
fn a_pod_whose_init_container_crash_loops_is_critical_as_kubectl_writes_it() {
    let assessment = assess_pod(
        &pod()
            .phase("Pending")
            .init_containers([container()
                .name("migrate")
                .ready(false)
                .waiting("CrashLoopBackOff")])
            .containers([container().ready(false).waiting("PodInitializing")])
            .created_minutes_ago(1)
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(words(&assessment.status), "Init:CrashLoopBackOff");
}

#[test]
fn a_pod_whose_init_container_ended_in_an_error_is_critical_one_that_completed_is_not() {
    let failed = assess_pod(
        &pod()
            .phase("Pending")
            .init_containers([container().name("migrate").terminated("Error")])
            .containers([container().ready(false).waiting("PodInitializing")])
            .row(),
        seen(),
    );
    assert_eq!(words(&failed.status), "Init:Error");

    let completed = assess_pod(
        &pod()
            .init_containers([container().name("migrate").terminated("Completed")])
            .row(),
        seen(),
    );
    assert_eq!(completed.severity, None);
}

#[test]
fn a_pod_pending_under_five_minutes_old_is_still_being_scheduled() {
    let assessment = assess_pod(
        &pod()
            .phase("Pending")
            .containers([])
            .conditions([condition("PodScheduled", "False")
                .reason("Unschedulable")
                .message("0/3 nodes are available: 3 Insufficient memory.")])
            .created_minutes_ago(KUBERNETES_HEALTH_GRACE_MS / MINUTE - 1)
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, None);
    assert!(assessment.reasons.is_empty());
    assert_eq!(words(&assessment.status), "Pending");
}

#[test]
fn a_pod_that_cannot_be_scheduled_says_so_with_the_schedulers_words() {
    let assessment = assess_pod(
        &pod()
            .phase("Pending")
            .containers([])
            .conditions([condition("PodScheduled", "False")
                .reason("Unschedulable")
                .message("0/3 nodes are available: 3 Insufficient memory.")])
            .created_minutes_ago(KUBERNETES_HEALTH_GRACE_MS / MINUTE)
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(reason_words(&assessment.reasons), ["Can't be scheduled"]);
    assert_eq!(
        assessment.message.as_deref(),
        Some("0/3 nodes are available: 3 Insufficient memory.")
    );
}

#[test]
fn a_pod_pending_with_nothing_to_say_reads_pending() {
    let assessment = assess_pod(
        &pod()
            .phase("Pending")
            .containers([])
            .conditions([])
            .created_minutes_ago(30)
            .row(),
        seen(),
    );
    assert_eq!(reason_words(&assessment.reasons), ["Pending"]);
}

#[test]
fn a_pod_running_but_not_ready_for_more_than_five_minutes_needs_a_look() {
    let assessment = assess_pod(
        &pod()
            .containers([container().ready(false)])
            .conditions([condition("Ready", "False")
                .reason("ContainersNotReady")
                .message("containers with unready status: [app]")
                .at(ago(12))])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(words(&assessment.status), "Not ready");
    assert_eq!(reason_words(&assessment.reasons), ["Not ready"]);
    assert_eq!(
        assessment.message.as_deref(),
        Some("containers with unready status: [app]")
    );
}

#[test]
fn a_pod_not_ready_for_under_five_minutes_is_warming_up_no_attention_but_it_reads_not_ready() {
    let assessment = assess_pod(
        &pod()
            .containers([container().ready(false)])
            .conditions([condition("Ready", "False").at(ago(2))])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Not ready");
    assert_eq!(assessment.tone, Tone::Warning);
}

#[test]
fn a_pod_oom_killed_within_the_hour_needs_a_look_though_it_runs_again() {
    let assessment = assess_pod(
        &pod()
            .containers([container().restarts(3).last_termination(
                "OOMKilled",
                Some(137),
                &ago(20),
            )])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(words(&assessment.status), "Running");
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Last restart: OOMKilled"]
    );
}

#[test]
fn an_oom_kill_more_than_an_hour_ago_is_history() {
    let assessment = assess_pod(
        &pod()
            .containers([container().last_termination(
                "OOMKilled",
                Some(137),
                &ago(KUBERNETES_HEALTH_RECENT_MS / MINUTE + 1),
            )])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, None);
}

#[test]
fn a_restart_that_ended_in_an_error_and_that_it_came_back_from_is_not_a_problem_by_itself() {
    let assessment = assess_pod(
        &pod()
            .containers([container()
                .restarts(1)
                .last_termination("Error", Some(1), &ago(5))])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, None);
}

#[test]
fn a_pod_whose_container_just_ended_is_being_restarted_a_warning_in_its_own_word() {
    let assessment = assess_pod(
        &pod()
            .containers([container().ready(false).terminated("OOMKilled").message("")])
            .conditions([condition("Ready", "False").at(ago(0))])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(words(&assessment.status), "OOMKilled");
}

#[test]
fn a_pod_evicted_in_the_last_hour_needs_a_look_with_the_evictions_reason() {
    let assessment = assess_pod(
        &pod()
            .phase("Failed")
            .reason("Evicted")
            .message("The node was low on resource: memory.")
            .containers([container().ready(false).terminated("")])
            .conditions([condition("Ready", "False").at(ago(10))])
            .owners(owners(&[("ReplicaSet", "checkout-7d9f8b6c5")]))
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(words(&assessment.status), "Evicted");
    // Coloured as Needs attention colours it: something to look at.
    assert_eq!(assessment.tone, Tone::Warning);
    assert_eq!(reason_words(&assessment.reasons), ["Evicted"]);
    assert_eq!(
        assessment.message.as_deref(),
        Some("The node was low on resource: memory.")
    );
}

#[test]
fn a_pod_evicted_long_ago_is_history_it_still_reads_evicted_but_needs_nothing() {
    let assessment = assess_pod(
        &pod()
            .phase("Failed")
            .reason("Evicted")
            .conditions([condition("Ready", "False").at(ago(60 * 24 * 7))])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Evicted");
    assert_eq!(assessment.tone, Tone::Neutral);
}

#[test]
fn a_pod_failed_recently_names_the_containers_reason() {
    let assessment = assess_pod(
        &pod()
            .phase("Failed")
            .containers([container()
                .ready(false)
                .terminated("Error")
                .message("panic: config not found")])
            .conditions([condition("Ready", "False").at(ago(3))])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(reason_words(&assessment.reasons), ["Failed", "Error"]);
    assert_eq!(
        assessment.message.as_deref(),
        Some("panic: config not found")
    );
}

#[test]
fn a_pod_failed_with_no_time_to_tell_when_is_not_flagged() {
    let assessment = assess_pod(&pod().phase("Failed").conditions([]).row(), seen());
    assert_eq!(assessment.severity, None);
}

#[test]
fn a_jobs_failed_pod_is_the_jobs_to_report() {
    let assessment = assess_pod(
        &pod()
            .phase("Failed")
            .conditions([condition("Ready", "False").at(ago(2))])
            .owners(owners(&[("Job", "nightly-28844160")]))
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, None);
}

#[test]
fn a_pod_in_phase_unknown_lost_its_node() {
    let assessment = assess_pod(&pod().phase("Unknown").row(), seen());
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(words(&assessment.status), "Unknown");
    assert_eq!(reason_words(&assessment.reasons), ["State unknown"]);
}

#[test]
fn a_pod_with_no_status_yet_reads_no_data_yet() {
    let assessment = assess_pod(
        &HealthRow {
            kind: Some("Pod".to_string()),
            name: Some("new".to_string()),
            namespace_key: Some("x".to_string()),
            last_seen_at: Some(seen()),
            ..HealthRow::default()
        },
        seen(),
    );
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "No data yet");
}

#[test]
fn a_pod_reads_its_phase_from_status_when_the_column_is_empty() {
    let row = HealthRow {
        phase: None,
        ..pod().phase("Succeeded").row()
    };
    assert_eq!(words(&assess_pod(&row, seen()).status), "Completed");
}

// --- a node ---

#[test]
fn a_node_ready_reads_ready() {
    let assessment = assess_node(&node().row(), seen());
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Ready");
}

#[test]
fn a_node_not_ready_is_critical_with_the_kubelets_message() {
    let assessment = assess_node(
        &node()
            .ready(Some(false))
            .conditions([condition("Ready", "False")
                .reason("KubeletNotReady")
                .message("PLEG is not healthy: pleg was last seen active 3m ago")])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(words(&assessment.status), "Not ready");
    assert_eq!(reason_words(&assessment.reasons), ["Not ready"]);
    assert_eq!(
        assessment.message.as_deref(),
        Some("PLEG is not healthy: pleg was last seen active 3m ago")
    );
}

#[test]
fn a_node_whose_ready_is_unknown_is_unreachable_crashed_off_or_cut_off() {
    let assessment = assess_node(
        &node()
            .ready(Some(false))
            .conditions([condition("Ready", "Unknown")
                .reason("NodeStatusUnknown")
                .message("Kubelet stopped posting node status.")])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    // Kubernetes' own word, from the taint it puts on such a node.
    assert_eq!(words(&assessment.status), "Unreachable");
    assert_eq!(reason_words(&assessment.reasons), ["Unreachable"]);
    assert_eq!(
        assessment.message.as_deref(),
        Some("Kubelet stopped posting node status.")
    );
}

#[test]
fn a_node_reads_not_ready_from_its_conditions_when_the_column_is_empty() {
    let assessment = assess_node(
        &node()
            .ready(None)
            .conditions([condition("Ready", "False")])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
}

#[test]
fn a_node_with_its_network_unavailable_is_critical() {
    let assessment = assess_node(
        &node()
            .conditions([
                condition("Ready", "True"),
                condition("NetworkUnavailable", "True")
                    .message("RouteController failed to create a route"),
            ])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(reason_words(&assessment.reasons), ["Network unavailable"]);
}

#[test]
fn a_node_not_ready_and_cut_off_from_the_network_says_both() {
    let assessment = assess_node(
        &node()
            .ready(Some(false))
            .conditions([
                condition("Ready", "False"),
                condition("NetworkUnavailable", "True"),
            ])
            .row(),
        seen(),
    );
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Not ready", "Network unavailable"]
    );
}

#[test]
fn a_node_under_memory_disk_or_pid_pressure_needs_a_look() {
    for (flag, word) in [
        ("memory", "Memory pressure"),
        ("disk", "Disk pressure"),
        ("pid", "PID pressure"),
    ] {
        let row = node()
            .memory(flag == "memory")
            .disk(flag == "disk")
            .pid(flag == "pid")
            .row();
        let assessment = assess_node(&row, seen());
        assert_eq!(assessment.severity, Some(Severity::Warning), "{flag}");
        assert_eq!(words(&assessment.status), word);
        assert_eq!(reason_words(&assessment.reasons), [word]);
    }
}

#[test]
fn a_node_under_several_pressures_lists_each() {
    let assessment = assess_node(&node().memory(true).disk(true).row(), seen());
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Memory pressure", "Disk pressure"]
    );
}

#[test]
fn a_node_reads_a_pressure_from_its_conditions_too() {
    let assessment = assess_node(
        &node()
            .conditions([
                condition("Ready", "True"),
                condition("DiskPressure", "True").message("ephemeral storage"),
            ])
            .row(),
        seen(),
    );
    assert_eq!(assessment.message.as_deref(), Some("ephemeral storage"));
}

#[test]
fn a_cordoned_node_is_a_state_not_a_problem() {
    let assessment = assess_node(&node().unschedulable(true).row(), seen());
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Scheduling disabled");
    assert_eq!(assessment.tone, Tone::Neutral);
}

#[test]
fn a_cordoned_node_not_ready_is_still_not_ready() {
    let assessment = assess_node(&node().unschedulable(true).ready(Some(false)).row(), seen());
    assert_eq!(assessment.severity, Some(Severity::Critical));
}

#[test]
fn a_node_that_reported_nothing_yet_reads_no_data_yet() {
    let assessment = assess_node(&node().ready(None).conditions([]).row(), seen());
    assert_eq!(words(&assessment.status), "No data yet");
}

// --- a Deployment ---

#[test]
fn a_deployment_with_every_replica_available_reads_available() {
    let assessment = assess_deployment(&deployment(3, 3).row(), seen());
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Available");
}

#[test]
fn a_deployment_with_none_available_is_critical() {
    let assessment = assess_deployment(&deployment(3, 0).row(), seen());
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(words(&assessment.status), "0 of 3 available");
    assert_eq!(reason_words(&assessment.reasons), ["0 of 3 available"]);
}

#[test]
fn a_deployment_short_of_replicas_with_no_rollout_under_way_needs_a_look() {
    let assessment = assess_deployment(&deployment(3, 1).row(), seen());
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(reason_words(&assessment.reasons), ["1 of 3 available"]);
}

#[test]
fn every_replica_available_while_the_new_ones_replace_the_old_is_rolling_out_not_just_available() {
    let assessment = assess_deployment(
        &deployment(3, 3)
            .progressing(condition("Progressing", "True").reason("ReplicaSetUpdated"))
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Rolling out");
    assert_eq!(assessment.tone, Tone::Neutral);
}

#[test]
fn a_deployment_short_of_replicas_while_it_rolls_out_is_rolling_out() {
    let assessment = assess_deployment(
        &deployment(3, 2)
            .progressing(condition("Progressing", "True").reason("ReplicaSetUpdated"))
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Rolling out");
}

#[test]
fn a_deployment_past_its_progress_deadline_is_critical_the_rollout_is_stuck() {
    let assessment = assess_deployment(
        &deployment(3, 2)
            .progressing(
                condition("Progressing", "False")
                    .reason("ProgressDeadlineExceeded")
                    .message("ReplicaSet \"checkout-5c9\" has timed out progressing."),
            )
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(words(&assessment.status), "Rollout stuck");
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Rollout stuck", "2 of 3 available"]
    );
    assert_eq!(
        assessment.message.as_deref(),
        Some("ReplicaSet \"checkout-5c9\" has timed out progressing.")
    );
}

#[test]
fn a_deployment_new_and_not_available_yet_is_starting() {
    let assessment = assess_deployment(&deployment(3, 0).created_minutes_ago(2).row(), seen());
    assert_eq!(assessment.severity, None);
}

#[test]
fn a_deployment_scaled_to_zero_is_never_a_problem() {
    let assessment = assess_deployment(&deployment(0, 0).row(), seen());
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Scaled to zero");
}

#[test]
fn a_deployment_paused_reads_paused_while_it_is_available() {
    let assessment = assess_deployment(&deployment(2, 2).paused(true).row(), seen());
    assert_eq!(words(&assessment.status), "Paused");
}

#[test]
fn a_deployment_with_no_spec_yet_reads_no_data_yet() {
    let assessment = assess_deployment(
        &HealthRow {
            kind: Some("Deployment".to_string()),
            name: Some("x".to_string()),
            namespace_key: Some("y".to_string()),
            last_seen_at: Some(seen()),
            ..HealthRow::default()
        },
        seen(),
    );
    assert_eq!(words(&assessment.status), "No data yet");
}

// --- a StatefulSet ---

fn stateful_set(desired: i64, ready: i64, revisions: (&str, &str)) -> HealthRow {
    workload("StatefulSet")
        .name("postgres")
        .spec(json!({ "replicas": desired }))
        .status(json!({
            "readyReplicas": ready,
            "currentRevision": revisions.0,
            "updateRevision": revisions.1,
        }))
        .row()
}

const SAME_REVISION: (&str, &str) = ("db-7c8", "db-7c8");
const UPDATING: (&str, &str) = ("db-7c8", "db-9a1");

#[test]
fn a_stateful_set_ready_reads_ready() {
    let assessment = assess_stateful_set(&stateful_set(3, 3, SAME_REVISION), seen());
    assert_eq!(words(&assessment.status), "Ready");
}

#[test]
fn a_stateful_set_with_no_replica_ready_is_critical() {
    let assessment = assess_stateful_set(&stateful_set(3, 0, SAME_REVISION), seen());
    assert_eq!(assessment.severity, Some(Severity::Critical));
}

#[test]
fn a_stateful_set_short_of_ready_replicas_needs_a_look() {
    let assessment = assess_stateful_set(&stateful_set(3, 2, SAME_REVISION), seen());
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(reason_words(&assessment.reasons), ["2 of 3 ready"]);
}

#[test]
fn a_stateful_set_short_while_an_update_replaces_its_pods_is_rolling_out() {
    let assessment = assess_stateful_set(&stateful_set(3, 2, UPDATING), seen());
    assert_eq!(assessment.severity, None);
}

#[test]
fn a_stateful_set_with_none_ready_is_critical_even_mid_update_the_update_cannot_go_on() {
    let assessment = assess_stateful_set(&stateful_set(3, 0, UPDATING), seen());
    assert_eq!(assessment.severity, Some(Severity::Critical));
}

#[test]
fn a_stateful_set_scaled_to_zero_is_never_a_problem() {
    let assessment = assess_stateful_set(&stateful_set(0, 0, SAME_REVISION), seen());
    assert_eq!(assessment.severity, None);
}

// --- a DaemonSet ---

/// `daemonSet(desired, ready, { misscheduled, updated })`: `updated` defaults to
/// `desired`; `Some(None)` leaves it out, as a row stored before it was read.
fn daemon_set(
    desired: i64,
    ready: i64,
    misscheduled: i64,
    updated: Option<Option<i64>>,
) -> HealthRow {
    let mut status = json!({
        "desiredNumberScheduled": desired,
        "numberReady": ready,
        "numberMisscheduled": misscheduled,
    });
    if let (Some(object), Some(updated)) =
        (status.as_object_mut(), updated.unwrap_or(Some(desired)))
    {
        object.insert("updatedNumberScheduled".into(), json!(updated));
    }
    workload("DaemonSet")
        .name("fluent-bit")
        .namespace("logging")
        .status(status)
        .row()
}

#[test]
fn a_daemon_set_ready_on_every_node_reads_ready() {
    let assessment = assess_daemon_set(&daemon_set(5, 5, 0, None), seen());
    assert_eq!(words(&assessment.status), "Ready");
}

#[test]
fn a_daemon_set_ready_on_no_node_is_critical() {
    let assessment = assess_daemon_set(&daemon_set(5, 0, 0, None), seen());
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(reason_words(&assessment.reasons), ["Ready on 0 of 5 nodes"]);
}

#[test]
fn a_daemon_set_ready_on_some_nodes_needs_a_look() {
    let assessment = assess_daemon_set(&daemon_set(5, 4, 0, None), seen());
    assert_eq!(assessment.severity, Some(Severity::Warning));
}

#[test]
fn a_daemon_set_short_while_a_rollout_updates_its_pods_is_rolling_out() {
    let assessment = assess_daemon_set(&daemon_set(5, 4, 0, Some(Some(3))), seen());
    assert_eq!(assessment.severity, None);
}

#[test]
fn a_daemon_set_stored_before_updated_number_scheduled_was_read_short_means_short() {
    let assessment = assess_daemon_set(&daemon_set(5, 4, 0, Some(None)), seen());
    assert_eq!(assessment.severity, Some(Severity::Warning));
}

#[test]
fn a_daemon_set_on_nodes_it_should_not_run_on_needs_a_look() {
    let assessment = assess_daemon_set(&daemon_set(5, 5, 2, None), seen());
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Runs on 2 nodes it should not"]
    );
}

#[test]
fn a_daemon_set_ready_nowhere_and_misscheduled_stays_critical_with_both_reasons() {
    let assessment = assess_daemon_set(&daemon_set(3, 0, 1, None), seen());
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(assessment.tone, Tone::Danger);
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Ready on 0 of 3 nodes", "Runs on 1 node it should not"]
    );
}

#[test]
fn a_daemon_set_with_no_node_to_run_on_is_neutral() {
    let assessment = assess_daemon_set(&daemon_set(0, 0, 0, None), seen());
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "No nodes to run on");
}

// --- a Job and a CronJob ---

#[derive(Debug, Clone, Copy, Default)]
struct JobFields<'a> {
    failed: bool,
    complete: bool,
    active: i64,
    cron_job: Option<&'a str>,
    created_minutes_ago: Option<i64>,
}

/// `job(name, {...})`: a Job of the billing namespace, an hour old.
fn job(name: &str, fields: JobFields<'_>) -> HealthRow {
    let mut job_conditions = Vec::new();
    if fields.failed {
        job_conditions.push(
            condition("Failed", "True")
                .reason("BackoffLimitExceeded")
                .message("Job has reached the specified backoff limit"),
        );
    }
    if fields.complete {
        job_conditions.push(condition("Complete", "True"));
    }
    workload("Job")
        .name(name)
        .namespace("billing")
        .owners(match fields.cron_job {
            Some(cron_job) => owners(&[("CronJob", cron_job)]),
            None => owners(&[]),
        })
        .created_minutes_ago(fields.created_minutes_ago.unwrap_or(60))
        .status(json!({
            "active": fields.active,
            "succeeded": i64::from(fields.complete),
            "failed": if fields.failed { 6 } else { 0 },
            "conditions": conditions(job_conditions),
        }))
        .row()
}

/// `cronJob(suspend)`: the invoice-run CronJob, nothing running.
fn cron_job(suspend: bool) -> HealthRow {
    workload("CronJob")
        .name("invoice-run")
        .namespace("billing")
        .spec(json!({ "schedule": "0 2 * * *", "suspend": suspend }))
        .status(json!({ "activeCount": 0 }))
        .row()
}

#[test]
fn a_failed_job_needs_a_look_with_kubernetes_reason_and_message() {
    let assessment = assess_job(&job(
        "backfill",
        JobFields {
            failed: true,
            ..JobFields::default()
        },
    ));
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(words(&assessment.status), "Failed");
    // Amber on its page, as its row in Needs attention.
    assert_eq!(assessment.tone, Tone::Warning);
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Failed", "BackoffLimitExceeded"]
    );
    assert_eq!(
        assessment.message.as_deref(),
        Some("Job has reached the specified backoff limit")
    );
}

#[test]
fn a_complete_a_running_and_a_waiting_job_need_nothing() {
    let complete = JobFields {
        complete: true,
        ..JobFields::default()
    };
    let running = JobFields {
        active: 1,
        ..JobFields::default()
    };
    assert_eq!(words(&assess_job(&job("a", complete)).status), "Completed");
    assert_eq!(words(&assess_job(&job("b", running)).status), "Running");
    assert_eq!(
        words(&assess_job(&job("c", JobFields::default())).status),
        "Pending"
    );
    assert_eq!(assess_job(&job("c", JobFields::default())).severity, None);
}

#[test]
fn a_cron_job_on_its_own_reads_scheduled_running_or_suspended() {
    assert_eq!(
        words(&assess_cron_job(&cron_job(false)).status),
        "Scheduled"
    );
    assert_eq!(words(&assess_cron_job(&cron_job(true)).status), "Suspended");
    let running = HealthRow {
        status: Some(json!({ "activeCount": 1 })),
        ..cron_job(false)
    };
    assert_eq!(words(&assess_cron_job(&running).status), "Running");
}

#[test]
fn a_cron_job_whose_newest_run_failed_reads_last_run_failed() {
    let assessment = assess_cron_job_with_runs(
        &cron_job(false),
        &[
            job(
                "invoice-run-28844160",
                JobFields {
                    complete: true,
                    cron_job: Some("invoice-run"),
                    created_minutes_ago: Some(60 * 24),
                    ..JobFields::default()
                },
            ),
            job(
                "invoice-run-28845600",
                JobFields {
                    failed: true,
                    cron_job: Some("invoice-run"),
                    created_minutes_ago: Some(60),
                    ..JobFields::default()
                },
            ),
        ],
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(words(&assessment.status), "Last run failed");
    assert_eq!(assessment.tone, Tone::Warning);
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Last run failed", "BackoffLimitExceeded"]
    );
}

#[test]
fn a_failed_run_that_a_newer_run_followed_is_history() {
    let assessment = assess_cron_job_with_runs(
        &cron_job(false),
        &[
            job(
                "invoice-run-28844160",
                JobFields {
                    failed: true,
                    cron_job: Some("invoice-run"),
                    created_minutes_ago: Some(60 * 24),
                    ..JobFields::default()
                },
            ),
            job(
                "invoice-run-28845600",
                JobFields {
                    complete: true,
                    cron_job: Some("invoice-run"),
                    created_minutes_ago: Some(60),
                    ..JobFields::default()
                },
            ),
        ],
    );
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Scheduled");
}

#[test]
fn a_suspended_cron_job_reads_suspended_whatever_its_last_run_did() {
    let assessment = assess_cron_job_with_runs(
        &cron_job(true),
        &[job(
            "invoice-run-1",
            JobFields {
                failed: true,
                cron_job: Some("invoice-run"),
                ..JobFields::default()
            },
        )],
    );
    assert_eq!(words(&assessment.status), "Suspended");
}

#[test]
fn another_cron_jobs_runs_are_not_this_ones() {
    let assessment = assess_cron_job_with_runs(
        &cron_job(false),
        &[job(
            "other-1",
            JobFields {
                failed: true,
                cron_job: Some("other"),
                ..JobFields::default()
            },
        )],
    );
    assert_eq!(assessment.severity, None);
}

#[test]
fn the_newest_run_is_the_one_created_last_then_the_later_name() {
    let run = |name: &str, minutes: i64| {
        job(
            name,
            JobFields {
                cron_job: Some("invoice-run"),
                created_minutes_ago: Some(minutes),
                ..JobFields::default()
            },
        )
    };
    let rows = [
        run("invoice-run-1", 30),
        run("invoice-run-3", 10),
        run("invoice-run-2", 10),
        job("standalone", JobFields::default()),
    ];
    let newest = newest_jobs(&rows);
    assert_eq!(newest.len(), 1);
    let key = object_key("CronJob", "billing", "invoice-run");
    assert_eq!(
        newest
            .iter()
            .find(|(cron_job, _)| *cron_job == key)
            .and_then(|(_, job)| job.name.as_deref()),
        Some("invoice-run-3")
    );
}

// --- volumes, autoscalers and the rest ---

fn claim(phase: &str, created_minutes_ago: i64) -> HealthRow {
    workload("PersistentVolumeClaim")
        .name("data-postgres-0")
        .created_minutes_ago(created_minutes_ago)
        .status(json!({ "phase": phase }))
        .row()
}

#[test]
fn a_bound_claim_reads_bound() {
    assert_eq!(
        words(&assess_volume_claim(&claim("Bound", 60), seen()).status),
        "Bound"
    );
}

#[test]
fn a_claim_waiting_for_a_volume_past_five_minutes_needs_a_look() {
    let assessment = assess_volume_claim(&claim("Pending", 60), seen());
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(reason_words(&assessment.reasons), ["Waiting for a volume"]);
    assert_eq!(
        assess_volume_claim(&claim("Pending", 2), seen()).severity,
        None
    );
}

#[test]
fn a_claim_that_lost_its_volume_is_critical() {
    let assessment = assess_volume_claim(&claim("Lost", 60), seen());
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(reason_words(&assessment.reasons), ["Lost its volume"]);
}

#[test]
fn a_volume_whose_reclaim_failed_is_critical_a_released_one_is_neutral() {
    let volume = |name: &str, phase: &str| HealthRow {
        kind: Some("PersistentVolume".to_string()),
        name: Some(name.to_string()),
        status: Some(json!({ "phase": phase })),
        last_seen_at: Some(seen()),
        ..HealthRow::default()
    };
    let failed = assess_volume(&volume("pv-1", "Failed"));
    assert_eq!(failed.severity, Some(Severity::Critical));
    assert_eq!(reason_words(&failed.reasons), ["Reclaim failed"]);

    let released = assess_volume(&volume("pv-2", "Released"));
    assert_eq!(released.severity, None);
    assert_eq!(released.tone, Tone::Neutral);
    assert_eq!(words(&released.status), "Released");
}

/// `autoscaler(current, { min, max, conditions })`: 2 to 10 replicas by default.
fn autoscaler(
    current: i64,
    min: i64,
    max: i64,
    autoscaler_conditions: Vec<Condition>,
) -> HealthRow {
    workload("HorizontalPodAutoscaler")
        .name("checkout")
        .spec(json!({ "minReplicas": min, "maxReplicas": max }))
        .status(json!({
            "currentReplicas": current,
            "desiredReplicas": current,
            "conditions": conditions(autoscaler_conditions),
        }))
        .row()
}

#[test]
fn an_autoscaler_with_headroom_reads_active() {
    assert_eq!(
        words(&assess_autoscaler(&autoscaler(4, 2, 10, Vec::new())).status),
        "Active"
    );
}

#[test]
fn an_autoscaler_at_its_maximum_needs_a_look() {
    let assessment = assess_autoscaler(&autoscaler(10, 2, 10, Vec::new()));
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(
        reason_words(&assessment.reasons),
        ["At its maximum of 10 replicas"]
    );
}

#[test]
fn an_autoscaler_whose_minimum_is_its_maximum_is_never_at_a_limit() {
    assert_eq!(
        assess_autoscaler(&autoscaler(3, 3, 3, Vec::new())).severity,
        None
    );
}

#[test]
fn an_autoscaler_that_cannot_read_its_metrics_cannot_scale() {
    let assessment = assess_autoscaler(&autoscaler(
        4,
        2,
        10,
        vec![condition("ScalingActive", "False")
            .reason("FailedGetResourceMetric")
            .message("unable to get metrics for resource cpu")],
    ));
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Can't scale: FailedGetResourceMetric"]
    );
    assert_eq!(
        assessment.message.as_deref(),
        Some("unable to get metrics for resource cpu")
    );
}

#[test]
fn an_autoscaler_of_a_target_scaled_to_zero_switched_scaling_off_on_purpose() {
    let assessment = assess_autoscaler(&autoscaler(
        0,
        2,
        10,
        vec![condition("ScalingActive", "False").reason("ScalingDisabled")],
    ));
    assert_eq!(assessment.severity, None);
}

#[test]
fn a_deployment_config_with_none_available_is_critical_one_part_way_is_rolling_out() {
    let config = |available: i64| {
        workload("DeploymentConfig")
            .name("legacy-web")
            .spec(json!({ "replicas": 2, "paused": false }))
            .status(json!({ "availableReplicas": available }))
            .row()
    };
    assert_eq!(
        assess_deployment_config(&config(0), seen()).severity,
        Some(Severity::Critical)
    );
    assert_eq!(
        words(&assess_deployment_config(&config(1), seen()).status),
        "Rolling out"
    );
    assert_eq!(
        words(&assess_deployment_config(&config(2), seen()).status),
        "Available"
    );
}

// One stuck deleting is a problem: `why_it_failed` pins why.
#[test]
fn a_namespace_reads_active_or_terminating_terminating_with_nothing_said_to_hold_it_is_no_problem()
{
    let terminating = assess_namespace(
        &HealthRow {
            kind: Some("Namespace".to_string()),
            name: Some("old".to_string()),
            status: Some(json!({ "phase": "Terminating" })),
            ..HealthRow::default()
        },
        seen(),
    );
    assert_eq!(terminating.severity, None);
    assert_eq!(words(&terminating.status), "Terminating");
    let active = assess_namespace(
        &HealthRow {
            kind: Some("Namespace".to_string()),
            name: Some("default".to_string()),
            ..HealthRow::default()
        },
        seen(),
    );
    assert_eq!(words(&active.status), "Active");
}

#[test]
fn a_kind_with_no_rules_says_its_state_and_is_never_flagged() {
    let route = assess_resource(
        &HealthRow {
            kind: Some("Route".to_string()),
            name: Some("frontend".to_string()),
            phase: Some("Rejected".to_string()),
            is_ready: Some(false),
            ..HealthRow::default()
        },
        seen(),
    );
    assert_eq!(route.severity, None);
    assert_eq!(words(&route.status), "Rejected");
    assert_eq!(route.tone, Tone::Warning);
}

// --- what ingest stores ---

#[test]
fn what_ingest_stores_is_the_verdict_of_the_rows_own_kind() {
    assert_eq!(
        health_severity(&deployment(3, 0).row(), seen()),
        Some(Severity::Critical)
    );
    assert_eq!(health_severity(&deployment(3, 3).row(), seen()), None);
    assert_eq!(
        health_severity(&node().memory(true).row(), seen()),
        Some(Severity::Warning)
    );
}

#[test]
fn what_ingest_stores_never_fails_on_a_row_it_cannot_read() {
    let broken = HealthRow {
        kind: Some("Pod".to_string()),
        name: Some("x".to_string()),
        status: Some(json!({ "containerStatuses": "not a list", "conditions": 7 })),
        ..HealthRow::default()
    };
    assert_eq!(health_severity(&broken, seen()), None);
}

// --- owners ---

#[test]
fn owners_are_read_from_the_stored_items_wrapper_and_from_a_bare_list() {
    let owner = |kind: &str, name: &str| Owner {
        kind: kind.to_string(),
        name: name.to_string(),
    };
    assert_eq!(
        crate::health::owners(Some(&owners(&[("ReplicaSet", "a-1")]))),
        [owner("ReplicaSet", "a-1")]
    );
    assert_eq!(
        crate::health::owners(Some(&json!([{ "kind": "Job", "name": "j" }]))),
        [owner("Job", "j")]
    );
    assert!(crate::health::owners(None).is_empty());
    assert!(crate::health::owners(Some(&Value::Null)).is_empty());
}

#[test]
fn a_replica_sets_deployment_drops_the_pod_template_hash_the_pod_carries() {
    assert_eq!(
        deployment_name_from_replica_set("api-gateway-v2-86f5d7d9c", Some("86f5d7d9c")),
        "api-gateway-v2"
    );
    // Without the label, the last part is taken for the hash.
    assert_eq!(
        deployment_name_from_replica_set("checkout-7d9f8b6c5", None),
        "checkout"
    );
}

#[test]
fn a_replication_controllers_deployment_config_comes_from_the_pods_label_else_its_name() {
    assert_eq!(
        deployment_config_name_from_replication_controller(
            "legacy-web-7",
            Some(&json!({ "openshift.io/deployment-config.name": "legacy-web" })),
        ),
        "legacy-web"
    );
    assert_eq!(
        deployment_config_name_from_replication_controller("legacy-web-12", None),
        "legacy-web"
    );
}

#[test]
fn a_pods_workload_follows_its_controller() {
    let reference = |kind: &str, name: &str| ObjectRef {
        kind: kind.to_string(),
        namespace: "payments".to_string(),
        name: name.to_string(),
    };
    assert_eq!(
        pod_workload(
            &pod()
                .owners(owners(&[("ReplicaSet", "checkout-7d9f8b6c5")]))
                .labels(json!({ "pod-template-hash": "7d9f8b6c5" }))
                .row()
        ),
        Some(reference("Deployment", "checkout"))
    );
    assert_eq!(
        pod_workload(&pod().owners(owners(&[("StatefulSet", "pg")])).row()),
        Some(reference("StatefulSet", "pg"))
    );
    assert_eq!(
        pod_workload(&pod().owners(owners(&[("Node", "node-1")])).row()),
        None
    );
    assert_eq!(pod_workload(&pod().row()), None);
}

#[test]
fn a_jobs_cron_job_is_its_owner_of_that_kind() {
    assert_eq!(
        job_cron_job(
            &workload("Job")
                .owners(owners(&[("CronJob", "nightly")]))
                .row()
        ),
        Some(ObjectRef {
            kind: "CronJob".to_string(),
            namespace: "payments".to_string(),
            name: "nightly".to_string(),
        })
    );
    assert_eq!(job_cron_job(&workload("Job").row()), None);
}

// --- a cluster's findings ---

/// A pod of the checkout Deployment whose container keeps crashing, OOMKilled.
fn crash_looping(name: &str) -> HealthRow {
    pod()
        .name(name)
        .owners(owners(&[("ReplicaSet", "checkout-7d9f8b6c5")]))
        .labels(json!({ "pod-template-hash": "7d9f8b6c5" }))
        .containers([container()
            .ready(false)
            .waiting("CrashLoopBackOff")
            .message(&format!(
                "back-off restarting failed container app in pod {name}"
            ))
            .last_termination("OOMKilled", Some(137), &ago(2))])
        .row()
}

fn keys(findings: &[AttentionFinding]) -> Vec<&str> {
    findings
        .iter()
        .map(|finding| finding.key.as_str())
        .collect()
}

#[test]
fn findings_fold_a_deployments_pods_into_the_deployment_one_row_with_why() -> Result<(), String> {
    let findings = attention_findings(
        &[
            deployment(3, 1).row(),
            crash_looping("checkout-7d9f8b6c5-aaaaa"),
            crash_looping("checkout-7d9f8b6c5-bbbbb"),
            pod()
                .name("checkout-7d9f8b6c5-ccccc")
                .owners(owners(&[("ReplicaSet", "checkout-7d9f8b6c5")]))
                .row(),
        ],
        seen(),
        true,
    );
    assert_eq!(findings.len(), 1);
    let finding = findings.first().ok_or("one finding")?;
    assert_eq!(finding.key, "Deployment:payments/checkout");
    assert_eq!(finding.kind, "Deployment");
    assert_eq!(finding.severity, Severity::Critical);
    // Its own reason first, then its pods' - each once.
    assert_eq!(
        reason_words(&finding.reasons),
        [
            "1 of 3 available",
            "CrashLoopBackOff",
            "Last restart: OOMKilled"
        ]
    );
    assert_eq!(finding.pod_count, Some(2));
    assert_eq!(
        finding.message.as_deref(),
        Some("back-off restarting failed container app in pod checkout-7d9f8b6c5-aaaaa")
    );
    Ok(())
}

#[test]
fn findings_fold_a_pod_into_a_healthy_deployment_too_its_pods_are_why_it_needs_a_look() {
    let findings = attention_findings(
        &[
            deployment(3, 3).row(),
            pod()
                .owners(owners(&[("ReplicaSet", "checkout-7d9f8b6c5")]))
                .containers([container().last_termination("OOMKilled", None, &ago(10))])
                .row(),
        ],
        seen(),
        true,
    );
    let summary: Vec<(&str, Severity, Vec<String>)> = findings
        .iter()
        .map(|finding| {
            (
                finding.key.as_str(),
                finding.severity,
                reason_words(&finding.reasons),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [(
            "Deployment:payments/checkout",
            Severity::Warning,
            vec!["Last restart: OOMKilled".to_string()],
        )]
    );
}

#[test]
fn findings_keep_a_pod_whose_workload_is_not_in_the_inventory_as_a_pod() {
    let findings = attention_findings(&[crash_looping("rollout-7d9f8b6c5-aaaaa")], seen(), true);
    assert_eq!(keys(&findings), ["Pod:payments/rollout-7d9f8b6c5-aaaaa"]);
}

#[test]
fn findings_never_mix_up_same_named_workloads_of_two_namespaces() {
    let findings = attention_findings(
        &[
            deployment(2, 2).namespace("shop").row(),
            deployment(2, 2).namespace("payments").row(),
            crash_looping("checkout-7d9f8b6c5-aaaaa"),
        ],
        seen(),
        true,
    );
    assert_eq!(keys(&findings), ["Deployment:payments/checkout"]);
}

#[test]
fn findings_list_each_pod_on_its_own_on_a_parts_page_fold_pods_false() {
    let findings = attention_findings(
        &[
            deployment(3, 1).row(),
            crash_looping("checkout-7d9f8b6c5-aaaaa"),
            crash_looping("checkout-7d9f8b6c5-bbbbb"),
        ],
        seen(),
        false,
    );
    let summary: Vec<(&str, Vec<String>)> = findings
        .iter()
        .map(|finding| (finding.key.as_str(), reason_words(&finding.reasons)))
        .collect();
    let crashing = || {
        vec![
            "CrashLoopBackOff".to_string(),
            "Last restart: OOMKilled".to_string(),
        ]
    };
    assert_eq!(
        summary,
        [
            // The critical pods first; the Deployment's own shortfall is a warning.
            ("Pod:payments/checkout-7d9f8b6c5-aaaaa", crashing()),
            ("Pod:payments/checkout-7d9f8b6c5-bbbbb", crashing()),
            (
                "Deployment:payments/checkout",
                vec!["1 of 3 available".to_string()]
            ),
        ]
    );
}

fn invoice_run() -> HealthRow {
    workload("CronJob")
        .name("invoice-run")
        .namespace("billing")
        .spec(json!({ "schedule": "0 2 * * *", "suspend": false }))
        .row()
}

fn failed_run(name: &str, minutes: i64) -> HealthRow {
    workload("Job")
        .name(name)
        .namespace("billing")
        .owners(owners(&[("CronJob", "invoice-run")]))
        .created_minutes_ago(minutes)
        .status(json!({
            "failed": 6,
            "conditions": conditions([condition("Failed", "True")
                .reason("BackoffLimitExceeded")
                .message("Job has reached the specified backoff limit")]),
        }))
        .row()
}

#[test]
fn findings_fold_a_cron_jobs_newest_failed_run_into_it_and_forget_a_run_a_newer_one_followed() {
    let findings = attention_findings(
        &[
            invoice_run(),
            failed_run("invoice-run-1", 60 * 24),
            failed_run("invoice-run-2", 60),
        ],
        seen(),
        true,
    );
    let summary: Vec<(&str, Vec<String>, Option<&str>)> = findings
        .iter()
        .map(|finding| {
            (
                finding.key.as_str(),
                reason_words(&finding.reasons),
                finding.message.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [(
            "CronJob:billing/invoice-run",
            vec![
                "Last run failed".to_string(),
                "BackoffLimitExceeded".to_string()
            ],
            Some("Job has reached the specified backoff limit"),
        )]
    );

    let succeeded_since = workload("Job")
        .name("invoice-run-3")
        .namespace("billing")
        .owners(owners(&[("CronJob", "invoice-run")]))
        .created_minutes_ago(5)
        .status(json!({
            "succeeded": 1,
            "conditions": conditions([condition("Complete", "True")]),
        }))
        .row();
    assert!(attention_findings(
        &[
            invoice_run(),
            failed_run("invoice-run-2", 60),
            succeeded_since
        ],
        seen(),
        true,
    )
    .is_empty());
}

#[test]
fn findings_keep_a_failed_job_of_a_cron_job_that_is_gone_as_the_job() {
    let orphan = workload("Job")
        .name("orphan-1")
        .namespace("billing")
        .owners(owners(&[("CronJob", "deleted")]))
        .status(json!({
            "conditions": conditions([condition("Failed", "True").reason("DeadlineExceeded")]),
        }))
        .row();
    assert_eq!(
        keys(&attention_findings(&[orphan], seen(), true)),
        ["Job:billing/orphan-1"]
    );
}

#[test]
fn findings_fold_a_crash_looping_job_pod_into_its_job_and_that_job_into_its_cron_job() {
    let findings = attention_findings(
        &[
            workload("CronJob").name("sync").namespace("ops").row(),
            workload("Job")
                .name("sync-28845600")
                .namespace("ops")
                .owners(owners(&[("CronJob", "sync")]))
                .status(json!({ "active": 1 }))
                .row(),
            pod()
                .name("sync-28845600-q8xz2")
                .namespace("ops")
                .owners(owners(&[("Job", "sync-28845600")]))
                .containers([container().ready(false).waiting("CrashLoopBackOff")])
                .row(),
        ],
        seen(),
        true,
    );
    let summary: Vec<(&str, Severity, Vec<String>)> = findings
        .iter()
        .map(|finding| {
            (
                finding.key.as_str(),
                finding.severity,
                reason_words(&finding.reasons),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [(
            "CronJob:ops/sync",
            Severity::Critical,
            vec!["CrashLoopBackOff".to_string()],
        )]
    );
}

#[test]
fn findings_list_the_most_urgent_first_critical_then_by_kind_then_by_name() {
    let findings = attention_findings(
        &[
            node().name("node-10").memory(true).row(),
            node().name("node-2").memory(true).row(),
            node().name("node-9").ready(Some(false)).row(),
            deployment(3, 1).name("web").row(),
            deployment(3, 0).name("api").row(),
            workload("PersistentVolumeClaim")
                .name("data-0")
                .status(json!({ "phase": "Lost" }))
                .row(),
        ],
        seen(),
        true,
    );
    assert_eq!(
        keys(&findings),
        [
            "Node:node-9",
            "Deployment:payments/api",
            "PersistentVolumeClaim:payments/data-0",
            "Node:node-2",
            "Node:node-10",
            "Deployment:payments/web",
        ]
    );
}

#[test]
fn findings_leave_out_what_needs_nothing_and_rows_with_no_kind_or_name() {
    let unnamed = |kind: &str, name: &str| HealthRow {
        kind: Some(kind.to_string()),
        name: Some(name.to_string()),
        ..HealthRow::default()
    };
    assert!(attention_findings(
        &[
            node().row(),
            deployment(2, 2).row(),
            pod().row(),
            unnamed("Pod", ""),
            unnamed("", "x"),
        ],
        seen(),
        true,
    )
    .is_empty());
}

#[test]
fn sorting_keeps_the_kind_order_the_card_lists() {
    assert_eq!(
        KUBERNETES_ATTENTION_KIND_ORDER
            .iter()
            .take(3)
            .collect::<Vec<_>>(),
        [&"Node", &"Deployment", &"StatefulSet"]
    );
    let finding = |key: &str, kind: &str, namespace: &str, name: &str| AttentionFinding {
        key: key.to_string(),
        kind: kind.to_string(),
        namespace: namespace.to_string(),
        name: name.to_string(),
        severity: Severity::Warning,
        reasons: Vec::new(),
        message: None,
        pod_count: None,
        pod: None,
    };
    let mut findings = vec![
        finding("Pod:a/x", "Pod", "a", "x"),
        finding("Unlisted:y", "Unlisted", "", "y"),
        finding("Node:z", "Node", "", "z"),
    ];
    sort_attention_findings(&mut findings);
    assert_eq!(keys(&findings), ["Node:z", "Pod:a/x", "Unlisted:y"]);
}

// --- the cluster's health ---

#[test]
fn the_cluster_is_unhealthy_with_anything_critical_degraded_with_warnings_healthy_otherwise() {
    assert_eq!(cluster_health([]), ClusterHealth::Healthy);
    assert_eq!(cluster_health([Severity::Warning]), ClusterHealth::Degraded);
    assert_eq!(
        cluster_health([Severity::Warning, Severity::Critical]),
        ClusterHealth::Unhealthy
    );
    assert_eq!(ClusterHealth::Unhealthy.as_str(), "Unhealthy");
}

#[test]
fn the_cluster_is_unhealthy_for_a_crash_looping_deployment_whose_pods_all_run_the_pill_that_said_healthy(
) {
    let findings = attention_findings(
        &[
            deployment(2, 0).row(),
            crash_looping("checkout-7d9f8b6c5-aaaaa"),
        ],
        seen(),
        true,
    );
    assert_eq!(
        cluster_health(findings.iter().map(|finding| finding.severity)),
        ClusterHealth::Unhealthy
    );
}
