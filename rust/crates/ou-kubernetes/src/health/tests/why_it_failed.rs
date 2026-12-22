//! The cases of Node's `KubernetesWhyItFailed.test.ts` that pin these rules (#9595):
//! a DeploymentConfig's page said "Unavailable" and nothing else, a container's page
//! only its name, and a namespace "Terminating" with no reason. The rules read what
//! Kubernetes and OpenShift report about each - a rollout's conditions, a
//! container's own state, and the conditions and finalizers that hold a namespace
//! being deleted - measured against the snapshot's own time, as every rule is. (Its
//! parser cases are the parser's; its ingest case is in `ingest`.)

use super::*;

// --- a DeploymentConfig's rollout ---

/// `deploymentConfig({...})`: frontend of the legacy namespace, 3 replicas wanted,
/// none available, about four days old.
fn deployment_config(available: i64, config_conditions: Vec<Condition>) -> DeploymentConfigRow {
    DeploymentConfigRow {
        desired: 3,
        available,
        paused: false,
        conditions: config_conditions,
        created_minutes_ago: 6000,
    }
}

#[derive(Debug, Clone)]
struct DeploymentConfigRow {
    desired: i64,
    available: i64,
    paused: bool,
    conditions: Vec<Condition>,
    created_minutes_ago: i64,
}

impl DeploymentConfigRow {
    fn paused(self) -> Self {
        Self {
            paused: true,
            ..self
        }
    }

    fn created_minutes_ago(self, created_minutes_ago: i64) -> Self {
        Self {
            created_minutes_ago,
            ..self
        }
    }

    fn row(self) -> HealthRow {
        HealthRow {
            kind: Some("DeploymentConfig".to_string()),
            namespace_key: Some("legacy".to_string()),
            name: Some("frontend".to_string()),
            spec: Some(json!({ "replicas": self.desired, "paused": self.paused })),
            status: Some(json!({
                "availableReplicas": self.available,
                "latestVersion": 4,
                "conditions": conditions(self.conditions),
            })),
            last_seen_at: Some(seen()),
            resource_creation_timestamp: Some(time_ago(self.created_minutes_ago)),
            ..HealthRow::default()
        }
    }
}

#[test]
fn past_its_deadline_critical_rollout_stuck_openshifts_message_and_since_when() {
    let assessment = assess_deployment_config(
        &deployment_config(
            2,
            vec![
                condition("Available", "True").reason("MinimumReplicasAvailable"),
                condition("Progressing", "False")
                    .reason("ProgressDeadlineExceeded")
                    .message("replication controller \"frontend-4\" has failed progressing")
                    .at(ago(42)),
            ],
        )
        .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(assessment.tone, Tone::Danger);
    assert_eq!(words(&assessment.status), "Rollout stuck");
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Rollout stuck", "2 of 3 available"]
    );
    assert_eq!(
        assessment.message.as_deref(),
        Some("replication controller \"frontend-4\" has failed progressing")
    );
    assert_eq!(assessment.since, Some(at(42)));
}

#[test]
fn a_version_openshift_could_not_create_rollout_failed_in_openshifts_word() {
    let assessment = assess_deployment_config(
        &deployment_config(
            3,
            vec![condition("Progressing", "False")
                .reason("ReplicationControllerCreateError")
                .message(
                    "replicationcontrollers \"frontend-5\" is forbidden: exceeded quota: compute",
                )],
        )
        .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(words(&assessment.status), "Rollout failed");
    assert_eq!(
        to_json(&assessment.reasons),
        json!([
            { "text": "Rollout failed" },
            {
                "text": KUBERNETES_REASON_AS_WRITTEN,
                "values": { "reason": "ReplicationControllerCreateError" },
            },
        ])
    );
    assert!(assessment
        .message
        .is_some_and(|message| message.contains("exceeded quota")));
}

#[test]
fn pods_it_cannot_create_say_so_beside_a_stuck_rollout() {
    let assessment = assess_deployment_config(
        &deployment_config(
            1,
            vec![
                condition("Progressing", "False").reason("ProgressDeadlineExceeded"),
                condition("ReplicaFailure", "True")
                    .reason("FailedCreate")
                    .message("pods \"frontend-4-x\" is forbidden: exceeded quota"),
            ],
        )
        .row(),
        seen(),
    );
    assert_eq!(
        reason_words(&assessment.reasons),
        [
            "Rollout stuck",
            "1 of 3 available",
            "Can't create pods: FailedCreate"
        ]
    );
    // The rollout's own message says nothing: the pods' failure does.
    assert_eq!(
        assessment.message.as_deref(),
        Some("pods \"frontend-4-x\" is forbidden: exceeded quota")
    );
}

#[test]
fn short_of_replicas_because_its_pods_cannot_be_created_is_a_warning_not_a_rollout() {
    let assessment = assess_deployment_config(
        &deployment_config(
            2,
            vec![condition("ReplicaFailure", "True")
                .reason("FailedCreate")
                .message("admission webhook denied the request")
                .at(ago(30))],
        )
        .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(words(&assessment.status), "2 of 3 available");
    assert_eq!(
        reason_words(&assessment.reasons),
        ["2 of 3 available", "Can't create pods: FailedCreate"]
    );
    assert_eq!(
        assessment.message.as_deref(),
        Some("admission webhook denied the request")
    );
    assert_eq!(assessment.since, Some(at(30)));
}

#[test]
fn none_available_and_why_its_pods_cannot_be_created() {
    let assessment = assess_deployment_config(
        &deployment_config(
            0,
            vec![condition("ReplicaFailure", "True").reason("FailedCreate")],
        )
        .row(),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(
        reason_words(&assessment.reasons),
        ["0 of 3 available", "Can't create pods: FailedCreate"]
    );
}

#[test]
fn a_rollout_someone_cancelled_is_no_failure_its_replicas_decide() {
    let cancelled = assess_deployment_config(
        &deployment_config(
            3,
            vec![condition("Progressing", "False").reason("RolloutCancelled")],
        )
        .row(),
        seen(),
    );
    assert_eq!(cancelled.severity, None);
    assert_eq!(words(&cancelled.status), "Available");
}

#[test]
fn paused_wins_over_a_rollout_that_failed_someone_chose_to_stop_it() {
    let paused = assess_deployment_config(
        &deployment_config(
            0,
            vec![condition("Progressing", "False").reason("ProgressDeadlineExceeded")],
        )
        .paused()
        .row(),
        seen(),
    );
    assert_eq!(paused.severity, None);
    assert_eq!(words(&paused.status), "Paused");
}

#[test]
fn part_way_through_a_rollout_with_nothing_failing_is_rolling_out() {
    let rolling = assess_deployment_config(
        &deployment_config(
            1,
            vec![condition("Progressing", "True").reason("ReplicationControllerUpdated")],
        )
        .row(),
        seen(),
    );
    assert_eq!(rolling.severity, None);
    assert_eq!(words(&rolling.status), "Rolling out");
}

#[test]
fn a_new_one_whose_pods_cannot_be_created_yet_is_still_starting() {
    let assessment = assess_deployment_config(
        &deployment_config(
            1,
            vec![condition("ReplicaFailure", "True").reason("FailedCreate")],
        )
        .created_minutes_ago(2)
        .row(),
        seen(),
    );
    assert_eq!(assessment.severity, None);
}

#[test]
fn the_stored_verdict_is_the_pages() {
    let row = deployment_config(
        2,
        vec![condition("Progressing", "False").reason("ProgressDeadlineExceeded")],
    )
    .row();
    assert_eq!(health_severity(&row, seen()), Some(Severity::Critical));
    assert_eq!(
        to_json(&assess_resource(&row, seen()).status),
        json!({ "text": "Rollout stuck" })
    );
}

// --- a Deployment short of replicas says when its pods cannot be created ---

fn shop_deployment(available: i64, deployment_conditions: Vec<Condition>) -> HealthRow {
    HealthRow {
        kind: Some("Deployment".to_string()),
        namespace_key: Some("shop".to_string()),
        name: Some("checkout".to_string()),
        spec: Some(json!({ "replicas": 3 })),
        status: Some(json!({
            "availableReplicas": available,
            "conditions": conditions(deployment_conditions),
        })),
        last_seen_at: Some(seen()),
        resource_creation_timestamp: Some(time_ago(6000)),
        ..HealthRow::default()
    }
}

#[test]
fn a_shortfall_gains_the_controllers_reason_and_its_message() {
    let assessment = assess_deployment(
        &shop_deployment(
            2,
            vec![
                condition("Progressing", "True").reason("NewReplicaSetAvailable"),
                condition("ReplicaFailure", "True")
                    .reason("FailedCreate")
                    .message("pods \"checkout-7d9f8b6c5-q\" is forbidden: exceeded quota"),
            ],
        ),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(
        reason_words(&assessment.reasons),
        ["2 of 3 available", "Can't create pods: FailedCreate"]
    );
    assert_eq!(
        assessment.message.as_deref(),
        Some("pods \"checkout-7d9f8b6c5-q\" is forbidden: exceeded quota")
    );
}

#[test]
fn a_stuck_rollout_says_since_when_and_why_its_pods_are_missing() {
    let assessment = assess_deployment(
        &shop_deployment(
            1,
            vec![
                condition("Progressing", "False")
                    .reason("ProgressDeadlineExceeded")
                    .at(ago(15)),
                condition("ReplicaFailure", "True").reason("FailedCreate"),
            ],
        ),
        seen(),
    );
    assert_eq!(
        reason_words(&assessment.reasons),
        [
            "Rollout stuck",
            "1 of 3 available",
            "Can't create pods: FailedCreate"
        ]
    );
    assert_eq!(assessment.since, Some(at(15)));
}

#[test]
fn every_replica_available_a_leftover_replica_failure_changes_nothing() {
    let assessment = assess_deployment(
        &shop_deployment(
            3,
            vec![condition("ReplicaFailure", "True").reason("FailedCreate")],
        ),
        seen(),
    );
    assert_eq!(assessment.severity, None);
    assert!(assessment.reasons.is_empty());
}

// --- a namespace being deleted ---

/// `namespace({...})`: old-shop, Terminating, with the controller's finalizer only.
fn namespace(phase: &str, namespace_conditions: Vec<Value>, finalizers: &[&str]) -> HealthRow {
    HealthRow {
        kind: Some("Namespace".to_string()),
        namespace_key: Some(String::new()),
        name: Some("old-shop".to_string()),
        spec: Some(json!({ "finalizers": finalizers })),
        status: Some(json!({ "phase": phase, "conditions": namespace_conditions })),
        last_seen_at: Some(seen()),
        resource_creation_timestamp: Some(time_ago(60 * 24 * 90)),
        ..HealthRow::default()
    }
}

const CONTROLLER_ONLY: &[&str] = &["kubernetes"];

/// `deletionConditions({...})`: the five conditions the namespace controller sets as
/// it starts deleting, each `True` with Kubernetes' message when given one.
#[derive(Debug, Clone, Copy, Default)]
struct Deletion<'a> {
    content_remaining: Option<&'a str>,
    finalizers_remaining: Option<&'a str>,
    content_failure: Option<&'a str>,
}

fn deletion_conditions(at_time: &str, deletion: Deletion<'_>) -> Vec<Value> {
    let flagged = |message: Option<&str>| if message.is_some() { "True" } else { "False" };
    conditions([
        condition("NamespaceDeletionDiscoveryFailure", "False")
            .reason("ResourcesDiscovered")
            .message("All resources successfully discovered")
            .at(at_time.to_string()),
        condition("NamespaceDeletionGroupVersionParsingFailure", "False")
            .reason("ParsedGroupVersions")
            .message("All legacy kube types successfully parsed")
            .at(at_time.to_string()),
        condition(
            "NamespaceDeletionContentFailure",
            flagged(deletion.content_failure),
        )
        .reason(if deletion.content_failure.is_some() {
            "ContentDeletionFailed"
        } else {
            "ContentDeleted"
        })
        .message(
            deletion
                .content_failure
                .unwrap_or("All content successfully deleted"),
        )
        .at(at_time.to_string()),
        condition(
            "NamespaceContentRemaining",
            flagged(deletion.content_remaining),
        )
        .reason(if deletion.content_remaining.is_some() {
            "SomeResourcesRemain"
        } else {
            "ContentRemoved"
        })
        .message(
            deletion
                .content_remaining
                .unwrap_or("All content successfully removed"),
        )
        .at(at_time.to_string()),
        condition(
            "NamespaceFinalizersRemaining",
            flagged(deletion.finalizers_remaining),
        )
        .reason(if deletion.finalizers_remaining.is_some() {
            "SomeFinalizersRemain"
        } else {
            "ContentHasNoFinalizers"
        })
        .message(
            deletion
                .finalizers_remaining
                .unwrap_or("All content-preserving finalizers finished"),
        )
        .at(at_time.to_string()),
    ])
}

#[test]
fn resources_and_finalizers_that_remain_past_the_grace_period_a_warning_in_kubernetes_words_since_it_began(
) {
    let assessment = assess_namespace(
        &namespace(
            "Terminating",
            deletion_conditions(
                &ago(45),
                Deletion {
                    content_remaining: Some(
                        "Some resources are remaining: persistentvolumeclaims. has 1 resource instances",
                    ),
                    finalizers_remaining: Some(
                        "Some content in the namespace has finalizers remaining: kubernetes.io/pvc-protection in 1 resource instances",
                    ),
                    ..Deletion::default()
                },
            ),
            CONTROLLER_ONLY,
        ),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(assessment.tone, Tone::Warning);
    assert_eq!(words(&assessment.status), "Terminating");
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Resources remain", "Finalizers remain"]
    );
    assert_eq!(
        assessment.message.as_deref(),
        Some(
            "Some resources are remaining: persistentvolumeclaims. has 1 resource instances; Some content in the namespace has finalizers remaining: kubernetes.io/pvc-protection in 1 resource instances"
        )
    );
    assert_eq!(assessment.since, Some(at(45)));
}

#[test]
fn a_deletion_that_failed_is_a_problem_at_once_whatever_its_age() {
    let assessment = assess_namespace(
        &namespace(
            "Terminating",
            deletion_conditions(
                &ago(1),
                Deletion {
                    content_failure: Some(
                        "Failed to delete all resource types, 1 remaining: Internal error occurred: failed calling webhook \"validate.example.com\"",
                    ),
                    ..Deletion::default()
                },
            ),
            CONTROLLER_ONLY,
        ),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Can't delete its content"]
    );
    assert!(assessment
        .message
        .is_some_and(|message| message.contains("failed calling webhook")));
}

#[test]
fn still_deleting_within_the_grace_period_is_only_terminating() {
    let assessment = assess_namespace(
        &namespace(
            "Terminating",
            deletion_conditions(
                &ago(2),
                Deletion {
                    content_remaining: Some(
                        "Some resources are remaining: pods. has 3 resource instances",
                    ),
                    ..Deletion::default()
                },
            ),
            CONTROLLER_ONLY,
        ),
        seen(),
    );
    assert_eq!(assessment.severity, None);
    assert!(assessment.reasons.is_empty());
    assert_eq!(words(&assessment.status), "Terminating");
    assert_eq!(assessment.tone, Tone::Warning);
}

#[test]
fn an_operators_finalizer_on_the_namespace_itself_holds_it_after_its_content_is_gone() {
    let assessment = assess_namespace(
        &namespace(
            "Terminating",
            deletion_conditions(&ago(30), Deletion::default()),
            &["kubernetes", "example.com/cleanup"],
        ),
        seen(),
    );
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(reason_words(&assessment.reasons), ["Finalizers remain"]);
    // Which one, as Kubernetes names it; never the controller's own.
    assert_eq!(assessment.message.as_deref(), Some("example.com/cleanup"));
}

#[test]
fn the_controllers_own_finalizer_alone_its_content_gone_holds_nothing() {
    let assessment = assess_namespace(
        &namespace(
            "Terminating",
            deletion_conditions(&ago(30), Deletion::default()),
            CONTROLLER_ONLY,
        ),
        seen(),
    );
    assert_eq!(assessment.severity, None);
    assert!(assessment.reasons.is_empty());
}

#[test]
fn a_namespace_stored_before_its_conditions_were_read_is_only_terminating() {
    let assessment = assess_namespace(
        &HealthRow {
            kind: Some("Namespace".to_string()),
            name: Some("old".to_string()),
            status: Some(json!({ "phase": "Terminating" })),
            ..HealthRow::default()
        },
        seen(),
    );
    assert_eq!(assessment.severity, None);
}

#[test]
fn an_active_namespace_is_fine_whatever_conditions_it_once_had() {
    let assessment = assess_namespace(
        &namespace(
            "Active",
            deletion_conditions(
                &ago(300),
                Deletion {
                    content_remaining: Some("left over"),
                    ..Deletion::default()
                },
            ),
            CONTROLLER_ONLY,
        ),
        seen(),
    );
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Active");
}

#[test]
fn a_namespace_is_measured_against_the_snapshots_time_so_ingest_and_the_page_agree() {
    let row = namespace(
        "Terminating",
        deletion_conditions(
            &iso(seen() - Duration::milliseconds(KUBERNETES_HEALTH_GRACE_MS)),
            Deletion {
                content_remaining: Some("Some resources are remaining: pods."),
                ..Deletion::default()
            },
        ),
        CONTROLLER_ONLY,
    );
    assert_eq!(health_severity(&row, seen()), Some(Severity::Warning));
    assert_eq!(
        health_severity(&row, seen_plus(60)),
        Some(Severity::Warning)
    );
}

#[test]
fn a_stuck_namespace_is_one_of_the_clusters_findings_with_its_reasons() -> Result<(), String> {
    let findings = attention_findings(
        &[namespace(
            "Terminating",
            deletion_conditions(
                &ago(45),
                Deletion {
                    content_remaining: Some("Some resources are remaining: pods."),
                    ..Deletion::default()
                },
            ),
            CONTROLLER_ONLY,
        )],
        seen(),
        true,
    );
    assert_eq!(findings.len(), 1);
    let finding = findings.first().ok_or("the namespace's finding")?;
    assert_eq!(finding.kind, "Namespace");
    assert_eq!(finding.key, "Namespace:old-shop");
    assert_eq!(reason_words(&finding.reasons), ["Resources remain"]);
    Ok(())
}

// --- one container of a pod ---

/// `podWith({...})`: a pod of the shop namespace whose Ready condition is as given.
fn pod_with(
    phase: &str,
    ready: (&str, String, &str),
    main: Vec<Value>,
    init: Vec<Value>,
) -> HealthRow {
    let (status, at_time, message) = ready;
    HealthRow {
        kind: Some("Pod".to_string()),
        namespace_key: Some("shop".to_string()),
        name: Some("checkout-7d9f8b6c5-x2k4q".to_string()),
        phase: Some(phase.to_string()),
        spec: Some(json!({ "nodeName": "node-b" })),
        status: Some(json!({
            "phase": phase,
            "conditions": conditions([condition("Ready", status).at(at_time).message(message)]),
            "containerStatuses": main,
            "initContainerStatuses": init,
        })),
        last_seen_at: Some(seen()),
        resource_creation_timestamp: Some(time_ago(600)),
        ..HealthRow::default()
    }
}

fn ready_long_ago() -> (&'static str, String, &'static str) {
    ("True", ago(600), "")
}

/// `containerStatus(fields)`: app, running and ready, with `fields` over it.
fn container_status(fields: Value) -> Value {
    let mut status = Map::new();
    status.insert("name".into(), json!("app"));
    status.insert("ready".into(), json!(true));
    status.insert("restartCount".into(), json!(0));
    status.insert("state".into(), json!("running"));
    status.insert("reason".into(), json!(""));
    status.insert("image".into(), json!("registry.example.com/app:1.4.2"));
    if let Value::Object(fields) = fields {
        status.extend(fields);
    }
    Value::Object(status)
}

#[test]
fn one_that_cannot_run_critical_in_kubernetes_word_how_its_last_run_ended_its_restarts_and_since_when(
) -> Result<(), String> {
    let assessment = assess_container(
        &pod_with(
            "Running",
            ("False", ago(90), ""),
            vec![
                container_status(json!({ "name": "sidecar" })),
                container_status(json!({
                    "ready": false,
                    "restartCount": 14,
                    "state": "waiting",
                    "reason": "CrashLoopBackOff",
                    "message": "back-off 5m0s restarting failed container=app",
                    "lastTerminationReason": "Error",
                    "lastTerminationExitCode": 2,
                    "lastTerminatedAt": ago(3),
                })),
            ],
            Vec::new(),
        ),
        "app",
        None,
        seen(),
    )
    .ok_or("the app container's verdict")?;
    assert_eq!(assessment.severity, Some(Severity::Critical));
    assert_eq!(assessment.tone, Tone::Danger);
    assert_eq!(words(&assessment.status), "CrashLoopBackOff");
    assert_eq!(
        reason_words(&assessment.reasons),
        ["CrashLoopBackOff", "Last restart: Error, exit code 2"]
    );
    assert_eq!(
        assessment.message.as_deref(),
        Some("back-off 5m0s restarting failed container=app")
    );
    // Failing since it stopped being ready, not since its last restart.
    assert_eq!(assessment.since, Some(at(90)));
    assert_eq!(assessment.container, "app");
    assert!(!assessment.is_init);
    assert_eq!(assessment.restarts, 14.0);
    assert!(!assessment.ready);
    assert_eq!(
        to_json(&assessment.last_termination),
        json!({ "reason": "Error", "exitCode": 2, "at": at(3) })
    );
    Ok(())
}

#[test]
fn one_that_ended_in_an_error_says_how_with_its_exit_code() -> Result<(), String> {
    let assessment = assess_container(
        &pod_with(
            "Failed",
            ("False", ago(20), ""),
            vec![container_status(json!({
                "ready": false,
                "state": "terminated",
                "reason": "Error",
                "exitCode": 1,
                "message": "panic: connection refused",
            }))],
            Vec::new(),
        ),
        "app",
        None,
        seen(),
    )
    .ok_or("the app container's verdict")?;
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(assessment.tone, Tone::Danger);
    assert_eq!(words(&assessment.status), "Error, exit code 1");
    assert_eq!(reason_words(&assessment.reasons), ["Error, exit code 1"]);
    assert_eq!(assessment.exit_code, Some(1.0));
    assert_eq!(
        assessment.message.as_deref(),
        Some("panic: connection refused")
    );
    assert_eq!(assessment.since, Some(at(20)));
    Ok(())
}

#[test]
fn an_oom_kill_says_its_word_without_the_code_which_adds_nothing() -> Result<(), String> {
    let assessment = assess_container(
        &pod_with(
            "Running",
            ready_long_ago(),
            vec![container_status(json!({
                "state": "terminated",
                "reason": "OOMKilled",
                "exitCode": 137,
                "ready": false,
            }))],
            Vec::new(),
        ),
        "app",
        None,
        seen(),
    )
    .ok_or("the app container's verdict")?;
    assert_eq!(words(&assessment.status), "OOMKilled");
    Ok(())
}

#[test]
fn an_init_container_is_found_among_the_init_containers_and_says_so() -> Result<(), String> {
    let assessment = assess_container(
        &pod_with(
            "Pending",
            ready_long_ago(),
            vec![container_status(json!({
                "state": "waiting",
                "reason": "PodInitializing",
                "ready": false,
            }))],
            vec![container_status(json!({
                "name": "migrate",
                "ready": false,
                "state": "waiting",
                "reason": "CrashLoopBackOff",
            }))],
        ),
        "migrate",
        None,
        seen(),
    )
    .ok_or("the migrate container's verdict")?;
    assert!(assessment.is_init);
    assert_eq!(words(&assessment.status), "CrashLoopBackOff");
    assert_eq!(assessment.severity, Some(Severity::Critical));
    Ok(())
}

#[test]
fn one_still_starting_waits_in_kubernetes_word_and_is_no_problem_yet() -> Result<(), String> {
    let assessment = assess_container(
        &pod_with(
            "Pending",
            ready_long_ago(),
            vec![container_status(json!({
                "state": "waiting",
                "reason": "ContainerCreating",
                "ready": false,
            }))],
            Vec::new(),
        ),
        "app",
        None,
        seen(),
    )
    .ok_or("the app container's verdict")?;
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "ContainerCreating");
    assert_eq!(assessment.tone, Tone::Warning);
    Ok(())
}

#[test]
fn one_that_finished_its_work_is_completed_quietly() -> Result<(), String> {
    let assessment = assess_container(
        &pod_with(
            "Succeeded",
            ready_long_ago(),
            vec![container_status(json!({
                "state": "terminated",
                "reason": "Completed",
                "exitCode": 0,
                "ready": false,
            }))],
            Vec::new(),
        ),
        "app",
        None,
        seen(),
    )
    .ok_or("the app container's verdict")?;
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Completed");
    assert_eq!(assessment.tone, Tone::Neutral);
    Ok(())
}

#[test]
fn running_but_not_ready_past_the_grace_period_says_so_with_the_kubelets_words(
) -> Result<(), String> {
    let assessment = assess_container(
        &pod_with(
            "Running",
            ("False", ago(12), "containers with unready status: [app]"),
            vec![container_status(json!({ "ready": false }))],
            Vec::new(),
        ),
        "app",
        None,
        seen(),
    )
    .ok_or("the app container's verdict")?;
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(words(&assessment.status), "Not ready");
    assert_eq!(reason_words(&assessment.reasons), ["Not ready"]);
    assert_eq!(
        assessment.message.as_deref(),
        Some("containers with unready status: [app]")
    );
    assert_eq!(assessment.since, Some(at(12)));
    Ok(())
}

#[test]
fn not_ready_for_a_moment_is_no_problem_yet() -> Result<(), String> {
    let assessment = assess_container(
        &pod_with(
            "Running",
            ("False", ago(1), ""),
            vec![container_status(json!({ "ready": false }))],
            Vec::new(),
        ),
        "app",
        None,
        seen(),
    )
    .ok_or("the app container's verdict")?;
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Not ready");
    Ok(())
}

#[test]
fn running_after_an_oom_kill_in_the_last_hour_is_worth_a_look() -> Result<(), String> {
    let assessment = assess_container(
        &pod_with(
            "Running",
            ready_long_ago(),
            vec![container_status(json!({
                "restartCount": 3,
                "lastTerminationReason": "OOMKilled",
                "lastTerminationExitCode": 137,
                "lastTerminatedAt": ago(20),
            }))],
            Vec::new(),
        ),
        "app",
        None,
        seen(),
    )
    .ok_or("the app container's verdict")?;
    assert_eq!(assessment.severity, Some(Severity::Warning));
    assert_eq!(words(&assessment.status), "Running");
    assert_eq!(
        reason_words(&assessment.reasons),
        ["Last restart: OOMKilled"]
    );
    assert_eq!(assessment.restarts, 3.0);
    Ok(())
}

#[test]
fn running_and_ready_is_fine_and_keeps_how_its_last_run_ended() -> Result<(), String> {
    let assessment = assess_container(
        &pod_with(
            "Running",
            ready_long_ago(),
            vec![container_status(json!({
                "restartCount": 1,
                "lastTerminationReason": "Error",
                "lastTerminationExitCode": 1,
                "lastTerminatedAt": ago(60 * 24),
            }))],
            Vec::new(),
        ),
        "app",
        None,
        seen(),
    )
    .ok_or("the app container's verdict")?;
    assert_eq!(assessment.severity, None);
    assert_eq!(words(&assessment.status), "Running");
    assert_eq!(
        assessment
            .last_termination
            .as_ref()
            .map(|last| last.reason.as_str()),
        Some("Error")
    );
    Ok(())
}

#[test]
fn a_container_the_pod_does_not_report_has_no_verdict() {
    let row = pod_with(
        "Running",
        ready_long_ago(),
        vec![container_status(json!({}))],
        Vec::new(),
    );
    assert_eq!(assess_container(&row, "missing", None, seen()), None);
    assert_eq!(assess_container(&row, "app", Some(true), seen()), None);
}

#[test]
fn a_container_assessment_serializes_as_nodes_object() -> Result<(), String> {
    let assessment = assess_container(
        &pod_with(
            "Running",
            ready_long_ago(),
            vec![container_status(
                json!({ "state": "waiting", "reason": "ContainerCreating", "ready": false }),
            )],
            Vec::new(),
        ),
        "app",
        None,
        seen(),
    )
    .ok_or("the app container's verdict")?;
    assert_eq!(
        to_json(&assessment),
        json!({
            "container": "app",
            "isInit": false,
            "restarts": 0,
            "ready": false,
            "state": "waiting",
            "exitCode": null,
            "lastTermination": null,
            "severity": null,
            "status": { "text": KUBERNETES_REASON_AS_WRITTEN, "values": { "reason": "ContainerCreating" } },
            "tone": "warning",
            "reasons": [],
        })
    );
    Ok(())
}
