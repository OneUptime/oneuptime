use chrono::{Duration, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    evaluate_hold_candidate, find_round_holding_cluster, find_round_holding_resource,
    HoldCandidateRow, RoundReference, Subject, TargetSlotLock,
};
use crate::auto_remediation::resource_type::AiResourceType;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn evaluate_hold_candidate_covers_self_subject_changed_full_auto_and_pending_verification() {
    let now = Utc::now();
    let self_id = Uuid::new_v4();
    let other_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();

    let self_ref = RoundReference {
        suggestion_id: self_id,
        created_at: now,
    };

    let mk_row = |id: Uuid,
                  status: &str,
                  execution_mode: &str,
                  verification_status: Option<&str>,
                  incident_id: Option<Uuid>,
                  alert_id: Option<Uuid>| HoldCandidateRow {
        id,
        status: status.to_string(),
        execution_mode: execution_mode.to_string(),
        verification_status: verification_status.map(str::to_string),
        incident_id,
        alert_id,
        rule_name_snapshot: Some("Rule A".to_string()),
        created_at: now - Duration::seconds(10),
    };
    let base_row = mk_row(self_id, "Planning", "Suggest", None, Some(inc_id), None);
    // Self is ignored
    assert!(evaluate_hold_candidate(
        &base_row,
        false,
        true,
        Some(self_ref),
        Some(Subject::Incident(inc_id))
    )
    .is_none());

    // Planning on same incident
    let same_inc = mk_row(other_id, "Planning", "Suggest", None, Some(inc_id), None);
    let h1 = evaluate_hold_candidate(
        &same_inc,
        false,
        false,
        Some(self_ref),
        Some(Subject::Incident(inc_id)),
    );
    assert!(h1.is_some_and(|h| h.reason.contains("already composing")));

    // Planning on same alert
    let same_alert = mk_row(other_id, "Planning", "Suggest", None, None, Some(alert_id));
    let h2 = evaluate_hold_candidate(
        &same_alert,
        false,
        false,
        Some(self_ref),
        Some(Subject::Alert(alert_id)),
    );
    assert!(h2.is_some_and(|h| h.reason.contains("already composing")));

    // Planning with has_changed_target = true on different subject
    let diff_subj = mk_row(other_id, "Planning", "Suggest", None, None, None);
    let h3 = evaluate_hold_candidate(&diff_subj, true, false, Some(self_ref), None);
    assert!(h3.is_some_and(|h| h.reason.contains("already running a change")));

    // Planning FullAuto ordered before self_ref
    let full_auto = mk_row(other_id, "Planning", "FullAuto", None, None, None);
    let h4 = evaluate_hold_candidate(&full_auto, false, false, Some(self_ref), None);
    assert!(h4.is_some_and(|h| h.reason.contains("unattended fix round")));

    // Planning Suggest on different subject with no changed target -> None
    assert!(evaluate_hold_candidate(&diff_subj, false, false, Some(self_ref), None).is_none());

    // Approved/AutoExecuted with verificationStatus = Pending -> hold
    let pending_verify = mk_row(other_id, "Approved", "Suggest", Some("Pending"), None, None);
    let h5 = evaluate_hold_candidate(&pending_verify, false, false, Some(self_ref), None);
    assert!(h5.is_some_and(|h| h.reason.contains("waiting for verification")));
}

/// A project, and a Kubernetes cluster of it.
async fn project_with_cluster(pool: &PgPool) -> Result<(Uuid, Uuid), sqlx::Error> {
    let (project_id, cluster_id) = (Uuid::new_v4(), Uuid::new_v4());
    let suffix = project_id.simple().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Brk Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("brk-{suffix}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'prod-k8s', $3, $4)"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .bind(format!("k8s-{suffix}"))
    .bind(format!("cid-{suffix}"))
    .execute(pool)
    .await?;
    Ok((project_id, cluster_id))
}

/// However many fixes a target had before, it is held by the round that is being planned, or
/// whose fix is still being verified, and by no other.
#[tokio::test]
async fn a_round_at_work_is_found_behind_all_the_fixes_a_target_had_before() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, cluster_id) = project_with_cluster(&pool).await?;
    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion"
             ("version", "projectId", "kubernetesClusterId", "resourceType", "resourceId",
              "suggestionType", "status", "executionMode", "verificationStatus", "createdAt")
           SELECT 1, $1, target."cluster", target."type", target."resource", 'CommandPlan',
                  CASE WHEN n % 2 = 0 THEN 'AutoExecuted' ELSE 'Approved' END, 'FullAuto',
                  'Verified', now() - n * interval '1 hour'
             FROM generate_series(2, 151) AS n,
                  (VALUES ($2::uuid, NULL::text, NULL::uuid), (NULL, 'Host', $3))
                    AS target("cluster", "type", "resource")"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(host_id)
    .execute(&pool)
    .await?;

    let pending = Some("Pending");
    // A round's status and its verification's, how many minutes that still has, how many hours
    // ago the round was made, and whether it holds its target.
    let rounds = [
        ("Planning", None, None, 0, true),
        // Its run was tried again.
        ("Planning", None, None, 3, true),
        ("AutoExecuted", pending, Some(15), 0, true),
        // It was approved two days after it was made.
        ("Approved", pending, Some(15), 48, true),
        ("AutoExecuted", pending, Some(-5), 1, true),
        // The verifier does not run.
        ("AutoExecuted", pending, Some(-15), 1, false),
        ("AutoExecuted", pending, None, 23, true),
        ("AutoExecuted", pending, None, 25, false),
        ("AutoExecuted", Some("Failed"), Some(15), 1, false),
    ];
    for (status, verification, minutes_left, hours_old, holds) in rounds {
        for (on_host, by_its_commands) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let round_id = Uuid::new_v4();
            let now = Utc::now();
            let cluster = (!on_host).then_some(cluster_id);
            let host = on_host.then_some(host_id);
            let is_made_for_it = !by_its_commands;
            sqlx::query(
                r#"INSERT INTO "AutoRemediationSuggestion"
                     ("_id", "version", "projectId", "kubernetesClusterId", "resourceType",
                      "resourceId", "suggestionType", "status", "executionMode",
                      "verificationStatus", "verificationDeadlineAt", "createdAt")
                   VALUES ($1, 1, $2, $3, $4, $5, 'CommandPlan', $6, 'FullAuto', $7, $8, $9)"#,
            )
            .bind(round_id)
            .bind(project_id)
            .bind(cluster.filter(|_| is_made_for_it))
            .bind(host.filter(|_| is_made_for_it).map(|_| "Host"))
            .bind(host.filter(|_| is_made_for_it))
            .bind(status)
            .bind(verification)
            .bind(minutes_left.map(|minutes| now + Duration::minutes(minutes)))
            .bind(now - Duration::hours(hours_old))
            .execute(&pool)
            .await?;
            if by_its_commands {
                sqlx::query(
                    r#"INSERT INTO "RunnerJob"
                         ("version", "projectId", "stepId", "runsOnGlobalRunner", "status",
                          "stepType", "origin", "script", "timeoutInMs", "claimDeadlineAt",
                          "autoRemediationSuggestionId", "kubernetesClusterId", "resourceType",
                          "resourceId", "createdAt")
                       VALUES (1, $1, 'ai-command-1', FALSE, 'Succeeded', $2, 'AiRemediation',
                               'restart web', 5000, now(), $3, $4, $5, $6, $7)"#,
                )
                .bind(project_id)
                .bind(if on_host {
                    "ResourceCommand"
                } else {
                    "Kubectl"
                })
                .bind(round_id)
                .bind(cluster)
                .bind(host.map(|_| "Host"))
                .bind(host)
                .bind(now - Duration::hours(5))
                .execute(&pool)
                .await?;
            }
            let hold = if on_host {
                let kind = AiResourceType::Host;
                find_round_holding_resource(&pool, project_id, kind, host_id, None, None, true)
                    .await?
            } else {
                find_round_holding_cluster(&pool, project_id, cluster_id, None, None, true).await?
            };
            assert_eq!(
                hold.map(|hold| hold.suggestion_id),
                holds.then_some(round_id),
                "{status} {verification:?}, {minutes_left:?} minutes left, {hours_old} hours old, on a host: {on_host}, by its commands: {by_its_commands}"
            );
            sqlx::query(
                r#"UPDATE "AutoRemediationSuggestion" SET "deletedAt" = now() WHERE "_id" = $1"#,
            )
            .bind(round_id)
            .execute(&pool)
            .await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn find_round_holding_cluster_resource_and_slot_lock_work_on_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, cluster_id) = project_with_cluster(&pool).await?;
    let resource_id = Uuid::new_v4();

    // TargetSlotLock acquire + Debug + release
    let lock = TargetSlotLock::acquire(&pool, "remediation", "cluster-1")
        .await?
        .ok_or("nobody else holds the slot")?;
    assert!(format!("{lock:?}").contains("TargetSlotLock"));
    // The next change waits for it, and not for ever.
    let wait = std::time::Duration::from_millis(500);
    assert!(
        TargetSlotLock::acquire_within(&pool, "remediation", "cluster-1", wait)
            .await?
            .is_none()
    );
    lock.release().await;
    let next = TargetSlotLock::acquire_within(&pool, "remediation", "cluster-1", wait).await?;
    next.ok_or("the slot was given back")?.release().await;

    // Empty returns None
    assert!(
        find_round_holding_cluster(&pool, project_id, cluster_id, None, None, true)
            .await?
            .is_none()
    );
    assert!(find_round_holding_resource(
        &pool,
        project_id,
        AiResourceType::DockerHost,
        resource_id,
        None,
        None,
        true
    )
    .await?
    .is_none());

    // Rule-driven suggestion without kubernetesClusterId/resourceId directly on row,
    // linked via RunnerJob (`extra_rows` query path for BOTH cluster and resource!)
    let cluster_sugg = Uuid::new_v4();
    let resource_sugg = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion"
             ("_id", "version", "projectId", "suggestionType", "status", "executionMode")
           VALUES
             ($1, 1, $3, 'CommandPlan', 'Planning', 'Suggest'),
             ($2, 1, $3, 'CommandPlan', 'Planning', 'Suggest')"#,
    )
    .bind(cluster_sugg)
    .bind(resource_sugg)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "RunnerJob"
             ("_id", "version", "projectId", "stepId", "runsOnGlobalRunner", "status",
              "stepType", "origin", "script", "timeoutInMs", "claimDeadlineAt",
              "autoRemediationSuggestionId", "kubernetesClusterId")
           VALUES ($1, 1, $2, 'ai-command-1', FALSE, 'Succeeded', 'Kubectl', 'AiRemediation',
                   'kubectl rollout restart', 5000, now(), $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cluster_sugg)
    .bind(cluster_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "RunnerJob"
             ("_id", "version", "projectId", "stepId", "runsOnGlobalRunner", "status",
              "stepType", "origin", "script", "timeoutInMs", "claimDeadlineAt",
              "autoRemediationSuggestionId", "resourceType", "resourceId")
           VALUES ($1, 1, $2, 'ai-approved-1', FALSE, 'Succeeded', 'ResourceCommand', 'AiRemediation',
                   'docker restart web', 5000, now(), $3, 'DockerHost', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(resource_sugg)
    .bind(resource_id)
    .execute(&pool)
    .await?;

    let c_hold =
        find_round_holding_cluster(&pool, project_id, cluster_id, None, None, true).await?;
    assert_eq!(c_hold.as_ref().map(|h| h.suggestion_id), Some(cluster_sugg));

    let r_hold = find_round_holding_resource(
        &pool,
        project_id,
        AiResourceType::DockerHost,
        resource_id,
        None,
        None,
        true,
    )
    .await?;
    assert_eq!(
        r_hold.as_ref().map(|h| h.suggestion_id),
        Some(resource_sugg)
    );
    Ok(())
}
