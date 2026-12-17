//! `AutoRemediation:SettleStrandedSuggestions`: a fix whose run ended without settling it says
//! why, on the fix and on its incident's or alert's feed; one that had already changed something
//! is left to its verification, and its channels are told; one whose run is still at work is
//! left alone.

use chrono::{DateTime, Duration, Utc};
use ou_ai::auto_remediation::stranded::{settle_stranded_suggestions, StrandedReport};
use ou_ai::{evaluate_rules_for_alert, evaluate_rules_for_incident};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceUpdateKind};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{is_minutes_after, time_of, Entry, TestResult, World};

const CLUSTER: &str = "5d1b1c64-5f1f-4d1a-9a52-0d1f3a7d9b11";

async fn sweep(world: &World, now: DateTime<Utc>) -> TestResult<StrandedReport> {
    Ok(settle_stranded_suggestions(&world.services, now, &|| true).await?)
}

/// A round of commands on a cluster, as its AI run keeps it while it works.
async fn cluster_round(world: &World, commands: Value, minutes_ago: i64) -> TestResult<Uuid> {
    let cluster_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "KubernetesCluster" ("_id", version, "projectId", name, slug,
               "clusterIdentifier")
           VALUES ($1, 1, $2, 'prod-eu', 'prod-eu', 'prod-eu') RETURNING "_id""#,
    )
    .bind(Uuid::parse_str(CLUSTER)?)
    .bind(world.project_id)
    .fetch_one(&world.pool)
    .await?;
    let run_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" (version, "projectId", "runType", "status",
               "triggeredByIncidentId", "attemptCount", "handedBackCount")
           VALUES (1, $1, 'RemediationExecution', 'Running', $2, 1, 0) RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .fetch_one(&world.pool)
    .await?;
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId",
               "status", "executionMode", "suggestionType", "aiRunId", "kubernetesClusterId",
               "ruleNameSnapshot", "commandPlan", "verificationWindowMinutes",
               "autoResolveOnRecovery", "createdAt")
           VALUES (1, $1, $2, 'Planning', 'FullAuto', 'CommandPlan', $3, $4,
               'AI remediation for cluster "prod-eu"', $5, 30, TRUE, $6)
           RETURNING "_id""#,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(run_id)
    .bind(cluster_id)
    .bind(json!({ "commands": commands }))
    .bind(Utc::now() - Duration::minutes(minutes_ago))
    .fetch_one(&world.pool)
    .await?)
}

fn restart(sequence: i64, execution: Option<Value>) -> Value {
    let mut command = json!({
        "sequence": sequence,
        "stepType": "Kubectl",
        "runnerId": "8f0f2c55-3c22-4a5e-8f0e-6a5a1f2b3c4d",
        "runnerNameSnapshot": "Kubernetes AI agent",
        "kubernetesClusterId": CLUSTER,
        "kubernetesClusterNameSnapshot": "prod-eu",
        "kubectlTier": "SafeWrite",
        "command": "kubectl rollout restart deployment/api -n shop",
        "timeoutInMs": 60000,
        "rationale": "The API stopped answering.",
        "expectedEffect": "Fresh pods answer.",
        "policyVerdict": "AutoApproved",
        "wasAutoExecuted": true
    });
    if let Some(execution) = execution {
        command["execution"] = execution;
    }
    command
}

#[tokio::test]
async fn a_pick_whose_run_failed_says_why_on_the_incidents_feed() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let now = Utc::now();
    world.ai_rule("Incident", "Checkout *rules*").await?;
    let made =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let [fix_id] = made.suggestion_ids[..] else {
        return Err(format!("one fix was expected: {made:?}").into());
    };

    // The run is still in the queue: nothing is stranded yet.
    assert_eq!(sweep(&world, now).await?, StrandedReport::default());
    assert_eq!(world.fix(fix_id).await?["status"], json!("Planning"));

    world
        .end_run(world.run_of(fix_id).await?, "Error", now)
        .await?;
    let report = sweep(&world, now).await?;
    assert_eq!((report.nothing_done, report.failed), (1, 0), "{report:?}");

    let fix = world.fix(fix_id).await?;
    assert_eq!(fix["status"], json!("NoneApplicable"));
    assert_eq!(
        fix["rationaleMarkdown"],
        json!("AI planning did not produce a proposal — the planning run failed. No runbook was proposed; you can still start one manually from the Runbooks card.")
    );
    assert_eq!(fix["verificationStatus"], Value::Null);
    let expected = Entry {
        event_type: "AutoRemediation".to_string(),
        // The rule's name is a person's text: it reads as it was typed.
        markdown: "⚡ **AI rule \"Checkout \\*rules\\*\": AI planning did not complete** (the planning run failed) — no runbook was proposed.".to_string(),
        color: "#6366f1".to_string(),
    };
    assert_eq!(world.incident_feed().await?, [expected]);
    // Nothing was changed, so nobody is interrupted in the incident's channels.
    assert!(world.channels.posted().is_empty());

    // Settled once: the next tick has nothing to say again.
    assert_eq!(sweep(&world, now).await?, StrandedReport::default());
    assert_eq!(world.incident_feed().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn every_end_of_a_run_says_what_it_was_on_the_alerts_feed() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let now = Utc::now();
    let rule_id = world.ai_rule("Alert", "Slow checkout").await?;
    let made = evaluate_rules_for_alert(&world.pool, world.project_id, world.alert_id).await?;
    let [fix_id] = made.suggestion_ids[..] else {
        return Err(format!("one fix was expected: {made:?}").into());
    };
    let run_id = world.run_of(fix_id).await?;
    let long_ago = now - Duration::minutes(6);

    for (status, ended, reason) in [
        (
            "Cancelled",
            now,
            "the planning run expired in the queue before it could start",
        ),
        ("Stale", now, "the planning run stopped responding"),
        (
            "Completed",
            long_ago,
            "the planning run completed without recording a proposal",
        ),
    ] {
        sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion" SET "status" = 'Planning' WHERE "_id" = $1"#,
        )
        .bind(fix_id)
        .execute(&world.pool)
        .await?;
        world.end_run(run_id, status, ended).await?;
        assert_eq!(sweep(&world, now).await?.nothing_done, 1, "{status}");
        let said = world.alert_feed().await?.pop().map(|entry| entry.markdown);
        assert_eq!(
            said,
            Some(format!(
                "⚡ **AI rule \"Slow checkout\": AI planning did not complete** ({reason}) — no runbook was proposed."
            ))
        );
    }

    // The run's row is gone: so is whatever it would have said.
    sqlx::query(r#"UPDATE "AIRun" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(run_id)
        .execute(&world.pool)
        .await?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "status" = 'Planning', "updatedAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(fix_id)
    .bind(now - Duration::minutes(9))
    .execute(&world.pool)
    .await?;
    // One tried again a moment ago names its new run before that run is made.
    assert_eq!(sweep(&world, now).await?, StrandedReport::default());
    assert_eq!(
        sweep(&world, now + Duration::minutes(2))
            .await?
            .nothing_done,
        1
    );
    let fix = world.fix(fix_id).await?;
    assert_eq!(
        fix["rationaleMarkdown"],
        json!("AI planning did not produce a proposal — the planning run no longer exists. No runbook was proposed; you can still start one manually from the Runbooks card.")
    );
    assert_eq!(fix["autoRemediationRuleId"], json!(rule_id.to_string()));
    Ok(())
}

#[tokio::test]
async fn a_run_that_just_completed_still_has_time_to_settle_its_fix() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let now = Utc::now();
    world.ai_rule("Incident", "Checkout").await?;
    let made =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let [fix_id] = made.suggestion_ids[..] else {
        return Err(format!("one fix was expected: {made:?}").into());
    };
    let run_id = world.run_of(fix_id).await?;
    world
        .end_run(run_id, "Completed", now - Duration::minutes(4))
        .await?;
    assert_eq!(sweep(&world, now).await?, StrandedReport::default());

    // A fix whose server died before its run was made is given its time too.
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "aiRunId" = NULL, "createdAt" = $2
           WHERE "_id" = $1"#,
    )
    .bind(fix_id)
    .bind(now - Duration::minutes(9))
    .execute(&world.pool)
    .await?;
    assert_eq!(sweep(&world, now).await?, StrandedReport::default());
    assert_eq!(
        sweep(&world, now + Duration::minutes(2))
            .await?
            .nothing_done,
        1
    );
    assert_eq!(
        world.incident_feed().await?[0].markdown,
        "⚡ **AI rule \"Checkout\": AI planning did not complete** (planning never started) — no runbook was proposed."
    );
    Ok(())
}

#[tokio::test]
async fn commands_that_already_ran_are_left_to_verification_and_the_channels_are_told() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    let now = Utc::now();
    let ran = json!({
        "status": "Succeeded",
        "runnerJobId": "0a0b0c0d-0000-4000-8000-00000000000a",
        "output": "deployment.apps/api restarted",
        "exitCode": 0
    });
    let commands = json!([
        restart(1, Some(ran.clone())),
        restart(2, Some(json!({ "status": "Pending" }))),
        restart(3, None)
    ]);
    let fix_id = cluster_round(&world, commands, 8).await?;
    world
        .end_run(world.run_of(fix_id).await?, "Stale", now)
        .await?;

    let report = sweep(&world, now).await?;
    assert_eq!((report.interrupted, report.nothing_done), (1, 0));

    let fix = world.fix(fix_id).await?;
    assert_eq!(fix["status"], json!("AutoExecuted"));
    assert_eq!(fix["verificationStatus"], json!("Pending"));
    // The round's own window, from now.
    assert!(is_minutes_after(
        time_of(&fix, "verificationDeadlineAt")?,
        now,
        30
    ));
    assert_eq!(
        fix["rationaleMarkdown"],
        json!("The AI remediation run was interrupted (the planning run stopped responding). The commands recorded on this suggestion DID run — review them and their outputs. Verification proceeds on the usual window.")
    );
    // The record of what ran is kept as it was, and the plan says it did not complete.
    assert_eq!(fix["commandPlan"]["executionStatus"], json!("Failed"));
    assert_eq!(fix["commandPlan"]["commands"][0]["execution"], ran);
    assert_eq!(fix["commandPlan"]["commands"][2].get("execution"), None);

    let said = "⚡ **AI remediation for cluster \"prod-eu\": the AI command run was interrupted after executing 2 command(s).** Review the executed commands on the suggestion; verification is watching the monitors.";
    assert_eq!(world.incident_feed().await?[0].markdown, said);
    let posted = world.channels.posted();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].markdown, said);
    assert_eq!(posted[0].record.event_type, WorkspaceEventType::Incident);
    assert_eq!(posted[0].record.id, world.incident_id.to_string());
    assert_eq!(posted[0].update_kinds, Some(vec![WorkspaceUpdateKind::Ai]));
    Ok(())
}

#[tokio::test]
async fn a_round_that_ran_nothing_is_called_by_its_cluster_also_once_that_is_deleted() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    let now = Utc::now();
    let fix_id = cluster_round(&world, json!([restart(1, None)]), 8).await?;
    world
        .end_run(world.run_of(fix_id).await?, "Error", now)
        .await?;
    // Deleting the cluster takes it off the round: its name is what is left.
    sqlx::query(r#"DELETE FROM "KubernetesCluster" WHERE "projectId" = $1"#)
        .bind(world.project_id)
        .execute(&world.pool)
        .await?;
    assert_eq!(world.fix(fix_id).await?["kubernetesClusterId"], Value::Null);

    assert_eq!(sweep(&world, now).await?.nothing_done, 1);
    assert_eq!(
        world.fix(fix_id).await?["rationaleMarkdown"],
        json!("The AI fix did not finish — the planning run failed. Nothing was run or proposed.")
    );
    assert_eq!(
        world.incident_feed().await?[0].markdown,
        "⚡ **AI remediation for cluster \"prod-eu\": the AI fix did not finish** (the planning run failed) — nothing was run or proposed."
    );
    assert!(world.channels.posted().is_empty());
    Ok(())
}

#[tokio::test]
async fn changes_sent_to_an_mcp_server_are_left_to_verification_and_unsent_ones_are_not(
) -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let now = Utc::now();
    let call = |status: &str| {
        json!({
            "sequence": 1,
            "serverId": "c8b1c0de-0000-4000-8000-000000000001",
            "serverNameSnapshot": "AWS",
            "toolName": "reboot_instance",
            "arguments": { "id": "i-1" },
            "status": status
        })
    };
    let mut fixes = Vec::new();
    for calls in [json!([call("Running")]), json!([call("Proposed")])] {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "alertId",
                   "status", "executionMode", "suggestionType", "ruleNameSnapshot",
                   "mcpToolCallPlan", "autoResolveOnRecovery", "createdAt")
               VALUES (1, $1, $2, 'Planning', 'FullAuto', 'McpToolCalls', 'Reboot it', $3,
                   FALSE, $4) RETURNING "_id""#,
        )
        .bind(world.project_id)
        .bind(world.alert_id)
        .bind(json!({ "calls": calls }))
        .bind(now - Duration::minutes(11))
        .fetch_one(&world.pool)
        .await?;
        fixes.push(id);
    }

    // The product goes by the name the installation set.
    let services = world
        .services
        .clone()
        .with_product_name(Some("Acme Cloud".to_string()));
    let report = settle_stranded_suggestions(&services, now, &|| true).await?;
    assert_eq!((report.interrupted, report.nothing_done), (1, 1));

    let sent = world.fix(fixes[0]).await?;
    assert_eq!(sent["status"], json!("AutoExecuted"));
    assert_eq!(sent["verificationStatus"], json!("Pending"));
    // No window of its own: the usual one.
    assert!(is_minutes_after(
        time_of(&sent, "verificationDeadlineAt")?,
        now,
        15
    ));
    let unsent = world.fix(fixes[1]).await?;
    assert_eq!(unsent["status"], json!("NoneApplicable"));
    assert_eq!(
        unsent["rationaleMarkdown"],
        json!("The fix through MCP servers did not finish — planning never started. Nothing was changed.")
    );

    let feed = world.alert_feed().await?;
    let told = "⚠️ **Acme Cloud AI's fix through MCP servers was interrupted after it sent 1 change.** Review them on the Remediation card; verification is watching the monitors.";
    assert!(
        feed.contains(&Entry {
            event_type: "AutoRemediation".to_string(),
            markdown: told.to_string(),
            color: "#ef4444".to_string(),
        }),
        "{feed:?}"
    );
    assert!(
        feed.iter().any(|entry| entry.markdown
            == "⚡ **AI rule \"Reboot it\": the fix through MCP servers did not finish** (planning never started) — nothing was changed."),
        "{feed:?}"
    );
    // Only the one that changed something is told in the alert's channels.
    let posted = world.channels.posted();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].markdown, told);
    assert_eq!(posted[0].record.event_type, WorkspaceEventType::Alert);
    Ok(())
}

#[tokio::test]
async fn a_person_who_dismisses_the_fix_first_is_not_written_over() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let now = Utc::now();
    world.ai_rule("Incident", "Checkout").await?;
    let made =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let [fix_id] = made.suggestion_ids[..] else {
        return Err(format!("one fix was expected: {made:?}").into());
    };
    world
        .end_run(world.run_of(fix_id).await?, "Error", now)
        .await?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "status" = 'Dismissed' WHERE "_id" = $1"#,
    )
    .bind(fix_id)
    .execute(&world.pool)
    .await?;
    assert_eq!(sweep(&world, now).await?, StrandedReport::default());
    assert_eq!(world.fix(fix_id).await?["status"], json!("Dismissed"));
    assert!(world.incident_feed().await?.is_empty());

    // Out of time, a tick leaves the rest to the next one.
    sqlx::query(r#"UPDATE "AutoRemediationSuggestion" SET "status" = 'Planning' WHERE "_id" = $1"#)
        .bind(fix_id)
        .execute(&world.pool)
        .await?;
    let report = settle_stranded_suggestions(&world.services, now, &|| false).await?;
    assert_eq!(report, StrandedReport::default());
    assert_eq!(world.fix(fix_id).await?["status"], json!("Planning"));
    Ok(())
}
