//! Node's `KubernetesHealthFailureDetail.test.ts`: what a list of what failed says
//! about each pod and node besides its verdict (#9537) - when the problem began
//! (`since`), which container it is about, and how a container's own run ended, exit
//! code and all. And how the cluster's hero counts each pod once, by what kubectl's
//! STATUS says (`pod_status_bucket`), so a crash-looping pod is never counted Running.

use super::*;

/// `node(conditions, isReady)`: node-3, under no pressure by its columns.
fn node_3(node_conditions: Vec<Condition>, is_ready: bool) -> HealthRow {
    node()
        .name("node-3")
        .ready(Some(is_ready))
        .conditions(node_conditions)
        .row()
}

// --- since when a pod has been failing ---

#[test]
fn a_crash_loop_since_the_pod_stopped_being_ready() {
    let assessment = assess_pod(
        &pod()
            .containers([container()
                .ready(false)
                .waiting("CrashLoopBackOff")
                .last_termination("Error", Some(1), &ago(2))])
            .conditions([condition("Ready", "False").at(ago(95))])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(assessment.since, Some(at(95)));
}

#[test]
fn a_crash_loop_with_no_ready_condition_falls_back_to_containers_ready_then_to_the_last_run_then_to_its_creation(
) {
    let from_containers_ready = assess_pod(
        &pod()
            .containers([container().ready(false).waiting("CrashLoopBackOff")])
            .conditions([condition("ContainersReady", "False").at(ago(40))])
            .row(),
        seen(),
    );
    assert_eq!(from_containers_ready.since, Some(at(40)));

    let from_last_run = assess_pod(
        &pod()
            .containers([container()
                .ready(false)
                .waiting("CrashLoopBackOff")
                .last_termination("OOMKilled", Some(137), &ago(7))])
            .conditions([])
            .row(),
        seen(),
    );
    assert_eq!(from_last_run.since, Some(at(7)));

    let from_creation = assess_pod(
        &pod()
            .containers([container().ready(false).waiting("ImagePullBackOff")])
            .conditions([])
            .created_minutes_ago(30)
            .row(),
        seen(),
    );
    assert_eq!(from_creation.since, Some(at(30)));
}

#[test]
fn a_failed_pod_since_it_failed() {
    let assessment = assess_pod(
        &pod()
            .phase("Failed")
            .reason("Evicted")
            .message("The node was low on resource: memory.")
            .containers([container().ready(false).state("terminated")])
            .conditions([condition("Ready", "False").at(ago(60 * 24 * 3))])
            .row(),
        seen(),
    );
    // History by now, but still says when.
    assert_eq!(assessment.severity, None);
    assert_eq!(assessment.since, Some(at(60 * 24 * 3)));
}

#[test]
fn a_failed_pod_that_says_no_time_has_no_since() {
    let assessment = assess_pod(&pod().phase("Failed").conditions([]).row(), seen());
    assert_eq!(assessment.since, None);
}

#[test]
fn a_pod_the_scheduler_cannot_place_since_it_found_no_node() {
    let assessment = assess_pod(
        &pod()
            .phase("Pending")
            .containers([])
            .conditions([condition("PodScheduled", "False")
                .reason("Unschedulable")
                .message("0/3 nodes are available: 3 Insufficient memory.")
                .at(ago(12))])
            .created_minutes_ago(20)
            .row(),
        seen(),
    );
    assert_eq!(reason_words(&assessment.reasons), ["Can't be scheduled"]);
    assert_eq!(assessment.since, Some(at(12)));
}

#[test]
fn any_other_pending_pod_since_it_was_created_even_while_it_is_still_starting() {
    let starting = assess_pod(
        &pod()
            .phase("Pending")
            .containers([])
            .conditions([])
            .created_minutes_ago(2)
            .row(),
        seen(),
    );
    assert_eq!(starting.severity, None);
    assert_eq!(starting.since, Some(at(2)));
}

#[test]
fn a_container_that_just_ended_and_a_pod_not_ready_for_long_since_it_stopped_being_ready() {
    let ended = assess_pod(
        &pod()
            .containers([container().ready(false).terminated("Error").exit_code(2)])
            .conditions([condition("Ready", "False").at(ago(1))])
            .row(),
        seen(),
    );
    assert_eq!(ended.since, Some(at(1)));

    let not_ready = assess_pod(
        &pod()
            .containers([container().ready(false).name("sidecar")])
            .conditions([condition("Ready", "False").at(ago(25))])
            .row(),
        seen(),
    );
    assert_eq!(reason_words(&not_ready.reasons), ["Not ready"]);
    assert_eq!(not_ready.since, Some(at(25)));
    assert_eq!(not_ready.container.as_deref(), Some("sidecar"));
}

#[test]
fn an_oom_kill_it_came_back_from_since_the_kill() {
    let assessment = assess_pod(
        &pod()
            .containers([container()
                .restarts(3)
                .last_termination("OOMKilled", Some(137), &ago(9))])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(assessment.since, Some(at(9)));
    assert_eq!(assessment.container.as_deref(), Some("app"));
}

#[test]
fn a_pod_in_phase_unknown_since_it_stopped_being_ready() {
    let assessment = assess_pod(
        &pod()
            .phase("Unknown")
            .conditions([condition("Ready", "Unknown").at(ago(18))])
            .row(),
        seen(),
    );
    assert_eq!(assessment.since, Some(at(18)));
}

#[test]
fn a_healthy_pod_has_no_since() {
    assert_eq!(assess_pod(&pod().row(), seen()).since, None);
}

// --- which container a pod's verdict is about ---

#[test]
fn the_one_that_cannot_run_of_several() {
    let assessment = assess_pod(
        &pod()
            .containers([
                container().name("proxy"),
                container()
                    .name("worker")
                    .ready(false)
                    .waiting("ImagePullBackOff")
                    .message("Back-off pulling image \"registry.example.com/worker:9.9\""),
            ])
            .conditions([condition("Ready", "False").at(ago(4))])
            .row(),
        seen(),
    );
    assert_eq!(assessment.container.as_deref(), Some("worker"));
    assert_eq!(
        assessment.message.as_deref(),
        Some("Back-off pulling image \"registry.example.com/worker:9.9\"")
    );
}

#[test]
fn an_init_container_that_cannot_run() {
    let assessment = assess_pod(
        &pod()
            .phase("Pending")
            .containers([container().ready(false).waiting("PodInitializing")])
            .init_containers([container()
                .name("migrate")
                .ready(false)
                .waiting("CrashLoopBackOff")])
            .row(),
        seen(),
    );
    assert_eq!(words(&assessment.status), "Init:CrashLoopBackOff");
    assert_eq!(assessment.container.as_deref(), Some("migrate"));
}

#[test]
fn the_container_a_failed_pods_failure_ended() {
    let assessment = assess_pod(
        &pod()
            .phase("Failed")
            .containers([
                container()
                    .name("proxy")
                    .terminated("Completed")
                    .exit_code(0),
                container().name("job").terminated("Error").exit_code(1),
            ])
            .conditions([condition("Ready", "False").at(ago(5))])
            .row(),
        seen(),
    );
    assert_eq!(assessment.container.as_deref(), Some("job"));
}

// --- how a container's own run ended, exit code and all ---

#[test]
fn a_failed_pod_says_the_containers_exit_code() {
    let assessment = assess_pod(
        &pod()
            .phase("Failed")
            .containers([container()
                .ready(false)
                .terminated("Error")
                .exit_code(1)
                .message("panic: config not found")])
            .conditions([condition("Ready", "False").at(ago(3))])
            .row(),
        seen(),
    );
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Failed", "Error, exit code 1"]
    );
    // Kubernetes' word stays a value: drawn as written in every language.
    assert_eq!(
        assessment
            .reasons
            .get(1)
            .map(|reason| to_json(&reason.values)),
        Some(json!({ "reason": "Error", "code": "1" }))
    );
}

#[test]
fn an_oom_kills_code_and_a_clean_exits_say_nothing_more_than_the_word() {
    let oom = assess_pod(
        &pod()
            .phase("Failed")
            .containers([container()
                .ready(false)
                .terminated("OOMKilled")
                .exit_code(137)])
            .conditions([condition("Ready", "False").at(ago(3))])
            .row(),
        seen(),
    );
    assert_eq!(reason_words(&oom.reasons), ["Failed", "OOMKilled"]);

    let clean = assess_pod(
        &pod()
            .phase("Failed")
            .containers([container()
                .ready(false)
                .terminated("DeadlineExceeded")
                .exit_code(0)])
            .conditions([condition("Ready", "False").at(ago(3))])
            .row(),
        seen(),
    );
    assert_eq!(reason_words(&clean.reasons), ["Failed", "DeadlineExceeded"]);
}

#[test]
fn a_container_that_just_ended_says_its_code_beside_its_word() {
    let assessment = assess_pod(
        &pod()
            .containers([container().ready(false).terminated("Error").exit_code(143)])
            .conditions([condition("Ready", "False").at(ago(0))])
            .row(),
        seen(),
    );
    assert_eq!(words(&assessment.status), "Error");
    assert_eq!(reason_words(&assessment.reasons), ["Error, exit code 143"]);
}

#[test]
fn an_init_container_that_failed_says_how() {
    let assessment = assess_pod(
        &pod()
            .phase("Pending")
            .containers([container().ready(false).waiting("PodInitializing")])
            .init_containers([container()
                .name("migrate")
                .ready(false)
                .terminated("Error")
                .exit_code(3)])
            .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(words(&assessment.status), "Init:Error");
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Init:Error, exit code 3"]
    );
}

#[test]
fn a_crash_loop_still_says_how_its_last_run_ended() {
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

// --- since when a node, a Job and a CronJob's run have been wrong ---

#[test]
fn a_node_not_ready_since_its_ready_condition_changed() {
    let assessment = assess_node(
        &node_3(
            vec![condition("Ready", "Unknown")
                .at(ago(33))
                .message("Kubelet stopped posting node status.")],
            false,
        ),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(assessment.since, Some(at(33)));
}

#[test]
fn a_node_whose_network_is_unavailable_and_one_under_pressure() {
    let network = assess_node(
        &node_3(
            vec![
                condition("Ready", "True"),
                condition("NetworkUnavailable", "True").at(ago(14)),
            ],
            true,
        ),
        seen(),
    );
    assert_eq!(network.since, Some(at(14)));

    let pressure = assess_node(
        &node_3(
            vec![
                condition("Ready", "True"),
                condition("DiskPressure", "True").at(ago(21)),
            ],
            true,
        ),
        seen(),
    );
    assert_eq!(pressure.since, Some(at(21)));
}

#[test]
fn a_ready_node_has_no_since() {
    let assessment = assess_node(&node_3(vec![condition("Ready", "True")], true), seen());
    assert_eq!(assessment.since, None);
}

#[test]
fn a_failed_job_and_a_cron_job_whose_newest_run_failed_since_the_failure() {
    let job = HealthRow {
        kind: Some("Job".to_string()),
        namespace_key: Some("payments".to_string()),
        name: Some("nightly-29001000".to_string()),
        owner_references: Some(owners(&[("CronJob", "nightly")])),
        spec: Some(json!({})),
        status: Some(json!({
            "conditions": conditions([condition("Failed", "True")
                .reason("BackoffLimitExceeded")
                .message("Job has reached the specified backoff limit")
                .at(ago(50))]),
        })),
        last_seen_at: Some(seen()),
        resource_creation_timestamp: Some(time_ago(70)),
        ..HealthRow::default()
    };
    assert_eq!(assess_job(&job).since, Some(at(50)));

    let cron_job = HealthRow {
        kind: Some("CronJob".to_string()),
        namespace_key: Some("payments".to_string()),
        name: Some("nightly".to_string()),
        spec: Some(json!({ "suspend": false })),
        status: Some(json!({})),
        last_seen_at: Some(seen()),
        resource_creation_timestamp: Some(time_ago(60 * 24 * 90)),
        ..HealthRow::default()
    };
    assert_eq!(
        assess_cron_job_with_runs(&cron_job, &[job]).since,
        Some(at(50))
    );
}

// --- how the cluster's hero counts a pod: once, as kubectl's STATUS says it ---

fn cannot_run(reason: &str) -> PodStatusBucketOf {
    PodStatusBucketOf {
        bucket: PodStatusBucket::CannotRun,
        reason: Some(reason.to_string()),
    }
}

#[test]
fn a_crash_looping_pod_is_crash_loop_back_off_never_running() {
    let row = pod()
        .containers([container().ready(false).waiting("CrashLoopBackOff")])
        .row();
    assert_eq!(
        pod_status_bucket(&row, seen()),
        cannot_run("CrashLoopBackOff")
    );
}

#[test]
fn a_pending_pod_whose_image_will_not_pull_is_image_pull_back_off_never_pending() {
    let row = pod()
        .phase("Pending")
        .containers([container().ready(false).waiting("ImagePullBackOff")])
        .row();
    assert_eq!(
        pod_status_bucket(&row, seen()),
        cannot_run("ImagePullBackOff")
    );
}

#[test]
fn an_init_container_that_cannot_run_is_counted_by_its_init_word() {
    let row = pod()
        .phase("Pending")
        .containers([])
        .init_containers([container()
            .name("migrate")
            .ready(false)
            .terminated("Error")
            .exit_code(1)])
        .row();
    assert_eq!(pod_status_bucket(&row, seen()), cannot_run("Init:Error"));
}

#[test]
fn every_wait_that_means_a_container_cannot_run_is_counted_so() {
    for reason in KUBERNETES_FAILING_WAIT_REASONS {
        let row = pod()
            .containers([container().ready(false).waiting(reason)])
            .row();
        assert_eq!(pod_status_bucket(&row, seen()), cannot_run(reason));
    }
}

#[test]
fn a_container_that_is_starting_is_not_a_pod_that_cannot_run() {
    let row = pod()
        .phase("Pending")
        .containers([container().ready(false).waiting("ContainerCreating")])
        .row();
    assert_eq!(
        pod_status_bucket(&row, seen()).bucket,
        PodStatusBucket::Pending
    );
}

#[test]
fn the_rest_by_phase_running_pending_failed_succeeded_unknown() {
    let bucket = |row: HealthRow| pod_status_bucket(&row, seen()).bucket;
    assert_eq!(bucket(pod().row()), PodStatusBucket::Running);
    assert_eq!(
        bucket(pod().phase("Pending").containers([]).row()),
        PodStatusBucket::Pending
    );
    assert_eq!(
        bucket(
            pod()
                .phase("Failed")
                .containers([container().ready(false).terminated("Error").exit_code(1)])
                .row()
        ),
        PodStatusBucket::Failed
    );
    assert_eq!(
        bucket(
            pod()
                .phase("Succeeded")
                .containers([container()
                    .ready(false)
                    .terminated("Completed")
                    .exit_code(0)])
                .row()
        ),
        PodStatusBucket::Succeeded
    );
    assert_eq!(
        bucket(pod().phase("Unknown").row()),
        PodStatusBucket::Unknown
    );
}

#[test]
fn a_pod_with_no_phase_yet_is_no_data_never_kubernetes_unknown() {
    let row = pod().no_phase().containers([]).row();
    assert_eq!(
        pod_status_bucket(&row, seen()).bucket,
        PodStatusBucket::NoData
    );
}

#[test]
fn a_pod_is_counted_unable_to_run_exactly_when_ingest_stores_it_critical() {
    let rows = [
        pod().row(),
        pod()
            .containers([container().ready(false).waiting("CrashLoopBackOff")])
            .row(),
        pod()
            .phase("Pending")
            .containers([container().ready(false).waiting("ErrImagePull")])
            .row(),
        pod()
            .phase("Pending")
            .containers([])
            .created_minutes_ago(30)
            .row(),
        pod()
            .phase("Failed")
            .containers([container().ready(false).terminated("Error").exit_code(1)])
            .conditions([condition("Ready", "False").at(ago(2))])
            .row(),
        pod().phase("Unknown").row(),
    ];
    for row in &rows {
        let is_cannot_run = pod_status_bucket(row, seen()).bucket == PodStatusBucket::CannotRun;
        assert_eq!(
            is_cannot_run,
            health_severity(row, seen()) == Some(Severity::Critical),
            "{row:?}"
        );
    }
}

#[test]
fn a_bucket_serializes_as_nodes_object() {
    let row = pod()
        .containers([container().ready(false).waiting("CrashLoopBackOff")])
        .row();
    assert_eq!(
        to_json(&pod_status_bucket(&row, seen())),
        json!({ "bucket": "cannotRun", "reason": "CrashLoopBackOff" })
    );
    assert_eq!(
        to_json(&pod_status_bucket(&pod().no_phase().row(), seen())),
        json!({ "bucket": "noData" })
    );
    assert_eq!(PodStatusBucket::CannotRun.as_str(), "cannotRun");
}
