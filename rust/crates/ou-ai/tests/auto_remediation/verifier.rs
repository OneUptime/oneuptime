//! `AutoRemediation:VerifyRemediations`: a fix is watched until its incident or alert is well
//! again, or its window ends; what was found is on the fix, on the feed and, where a person may
//! have to act, in the channels; a fix that helped resolves its incident where its rule says so,
//! and one that did not is undone by the runbook named for that.

use chrono::{DateTime, Duration, Utc};
use ou_ai::auto_remediation::verifier::{verify_remediations, VerificationReport};
use ou_ai::{evaluate_rules_for_alert, evaluate_rules_for_incident};
use ou_model_hooks::feed::{GREEN_500, RED_500};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{Entry, TestResult, World};

async fn sweep(world: &World, now: DateTime<Utc>) -> TestResult<VerificationReport> {
    Ok(verify_remediations(&world.services, now, &|| true).await?)
}

/// The tick found nothing to settle, and still watches `waiting` fixes.
fn still_watching(waiting: u64) -> VerificationReport {
    VerificationReport {
        waiting,
        ..VerificationReport::default()
    }
}

/// The fix of the incident the project's one rule runs without asking.
async fn fix_the_incident(world: &World) -> TestResult<Uuid> {
    let made =
        evaluate_rules_for_incident(&world.pool, world.project_id, world.incident_id).await?;
    let [fix_id] = made.suggestion_ids[..] else {
        return Err(format!("one fix was expected: {made:?}").into());
    };
    Ok(fix_id)
}

/// What the incident's feed says of verifying and undoing its fix, the first first.
async fn said(world: &World) -> TestResult<Vec<Entry>> {
    let mut entries = world.incident_feed().await?;
    entries.retain(|entry| {
        entry.markdown.contains("verification:") || entry.markdown.contains("rollback")
    });
    Ok(entries)
}

fn entry(markdown: &str, color: &str) -> Entry {
    Entry {
        event_type: "AutoRemediation".to_string(),
        markdown: markdown.to_string(),
        color: color.to_string(),
    }
}

/// What the channels were told of it.
fn told(world: &World) -> Vec<String> {
    world
        .channels
        .posted()
        .into_iter()
        .map(|message| message.markdown)
        .collect()
}

#[tokio::test]
async fn a_fix_that_brought_the_service_back_resolves_the_incident_and_says_so() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.monitor_down().await?;
    let runbook = world.runbook("Restart checkout").await?;
    world
        .runbook_rule("Incident", "Checkout is down", runbook, true)
        .await?;
    let fix_id = fix_the_incident(&world).await?;
    let now = Utc::now();

    // The runbook still runs.
    assert_eq!(sweep(&world, now).await?, still_watching(1));
    // It ended, and the service is not back yet.
    world
        .end_runbook(fix_id, "Completed", now + Duration::minutes(2))
        .await?;
    assert_eq!(
        sweep(&world, now + Duration::minutes(3)).await?,
        still_watching(1)
    );
    assert_eq!(said(&world).await?, []);

    world.bring_up(monitor).await?;
    let report = sweep(&world, now + Duration::minutes(4)).await?;
    assert_eq!((report.verified, report.settled()), (1, 1));

    let note = "Runbook \"Restart checkout\" completed and the monitor(s) returned to an operational state within the verification window.";
    let fix = world.fix(fix_id).await?;
    assert_eq!(fix["verificationStatus"], json!("Verified"));
    assert_eq!(fix["verificationNote"], json!(note));
    let markdown = format!("✅ **Auto-remediation verification:** {note}");
    assert_eq!(said(&world).await?, [entry(&markdown, GREEN_500)]);
    assert_eq!(told(&world), [markdown]);
    assert_eq!(
        world.incident_states().await?,
        [(
            "Resolved".to_string(),
            Some("Auto-resolved by auto-remediation: runbook \"Restart checkout\" (rule \"Checkout is down\") completed and the monitor(s) recovered within the verification window.".to_string())
        )]
    );

    // Said once.
    let again = sweep(&world, now + Duration::minutes(5)).await?;
    assert_eq!(again, VerificationReport::default());
    assert_eq!(said(&world).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_runbook_that_failed_is_undone_by_the_one_named_for_that() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let runbook = world.runbook("Deploy the new checkout").await?;
    let undo = world.runbook("Roll checkout back").await?;
    world
        .runbook_rule("Incident", "Checkout is down", runbook, true)
        .await?;
    let fix_id = fix_the_incident(&world).await?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "runbookTrackRecord" = $2 WHERE "_id" = $1"#,
    )
    .bind(fix_id)
    .bind(json!({
        "runs": 3,
        "compensatingRollback": {
            "rollbackRunbookId": undo.to_string(),
            "rollbackInputOverrides": { "release": "41" }
        }
    }))
    .execute(&world.pool)
    .await?;
    let now = Utc::now();
    world.end_runbook(fix_id, "Failed", now).await?;

    assert_eq!(sweep(&world, now).await?.failed, 1);

    let failed = "Runbook \"Deploy the new checkout\" failed — remediation was not verified.";
    let fix = world.fix(fix_id).await?;
    assert_eq!(fix["verificationStatus"], json!("Failed"));
    assert_eq!(
        fix["verificationNote"],
        json!(format!(
            "{failed} Compensating rollback started runbook \"Roll checkout back\"."
        ))
    );
    let runs = world.runs_of_runbook(undo).await?;
    let [run] = &runs[..] else {
        return Err(format!("one rollback was expected: {runs:?}").into());
    };
    assert_eq!(run["status"], json!("Scheduled"));
    assert_eq!(run["triggerType"], json!("AutoRemediation"));
    assert_eq!(run["incidentId"], json!(world.incident_id.to_string()));
    assert_eq!(run["inputs"], json!({ "release": "41" }));
    assert_eq!(
        run["triggerDetails"],
        json!({
            "compensatingRollbackForSuggestionId": fix_id.to_string(),
            "originalRunbookId": runbook.to_string(),
            "originalRunbookExecutionId": fix["runbookExecutionId"]
        })
    );
    let run_id = run["_id"].as_str().unwrap_or_default();
    assert_eq!(world.queued_runs(run_id).await?, 1);
    assert_eq!(world.runs_started_by(), [("System".to_string(), None)]);
    let kept = &fix["runbookTrackRecord"];
    assert_eq!(kept["runs"], json!(3));
    assert_eq!(
        kept["compensatingRollback"]["rollbackStatus"],
        json!("Succeeded")
    );
    assert_eq!(
        kept["compensatingRollback"]["rollbackExecutionId"],
        json!(run_id)
    );

    let verified = format!("⚠️ **Auto-remediation verification:** {failed}");
    let undone = "↩️ **Auto-remediation runbook rollback started** — started rollback runbook \"Roll checkout back\" after \"Deploy the new checkout\" failed verification. Escalation continues as normal.";
    assert_eq!(
        said(&world).await?,
        [entry(&verified, RED_500), entry(undone, GREEN_500)]
    );
    assert_eq!(told(&world), [verified, undone.to_string()]);

    // Undone once.
    assert_eq!(
        sweep(&world, now + Duration::minutes(1)).await?,
        VerificationReport::default()
    );
    assert_eq!(world.runs_of_runbook(undo).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn an_undo_that_cannot_start_says_why_and_starts_nothing() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let runbook = world.runbook("Restart checkout").await?;
    let undo = world.runbook("Stop checkout").await?;
    world
        .runbook_rule("Incident", "Checkout is down", runbook, true)
        .await?;
    let fix_id = fix_the_incident(&world).await?;
    let now = Utc::now();
    world.end_runbook(fix_id, "Failed", now).await?;

    // Each case: the undo it names, what is in the way, and what is said.
    let cases = [
        (
            runbook,
            None,
            "rollback rejected** — Configured rollback runbook ID matches the remediation runbook itself; self-rollback cycle rejected.",
        ),
        (
            undo,
            Some(r#"UPDATE "Runbook" SET "isEnabled" = FALSE WHERE name = 'Stop checkout'"#),
            "rollback failed** — The configured rollback runbook is disabled.",
        ),
        (
            undo,
            Some(r#"UPDATE "Runbook" SET "isEnabled" = TRUE, steps = '[]' WHERE name = 'Stop checkout'"#),
            "rollback failed** — The configured rollback runbook has no steps.",
        ),
        (
            Uuid::new_v4(),
            None,
            "rollback failed** — The configured rollback runbook was not found in this project.",
        ),
        (
            undo,
            Some(r#"UPDATE "Project" SET "enableAi" = FALSE"#),
            "rollback did not run** — OneUptime AI is turned off for this project (Enable AI, under Project Settings → AI → AI Features), so this command was not sent to its agent.",
        ),
    ];
    for (named, in_the_way, why) in cases {
        if let Some(sql) = in_the_way {
            sqlx::query(sql).execute(&world.pool).await?;
        }
        sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion"
               SET "verificationStatus" = 'Pending', "runbookTrackRecord" = $2
               WHERE "_id" = $1"#,
        )
        .bind(fix_id)
        .bind(json!({ "rollbackRunbookId": named.to_string() }))
        .execute(&world.pool)
        .await?;
        assert_eq!(sweep(&world, now).await?.failed, 1, "{why}");
        let last = said(&world).await?.pop().map(|entry| entry.markdown);
        assert!(
            last.as_deref()
                .is_some_and(|last| last.contains(why)
                    && last.ends_with("Manual intervention may be needed.")),
            "{last:?} does not say {why}"
        );
        let fix = world.fix(fix_id).await?;
        assert_eq!(
            fix["runbookTrackRecord"]["compensatingRollback"]["rollbackStatus"],
            json!("Failed"),
            "{why}"
        );
    }
    assert_eq!(world.runs_of_runbook(undo).await?.len(), 0);
    assert_eq!(world.runs_of_runbook(runbook).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_service_still_down_when_the_window_ends_was_not_fixed() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let runbook = world.runbook("Restart checkout").await?;
    world
        .runbook_rule("Alert", "Slow checkout", runbook, true)
        .await?;
    let made = evaluate_rules_for_alert(&world.pool, world.project_id, world.alert_id).await?;
    let [fix_id] = made.suggestion_ids[..] else {
        return Err(format!("one fix was expected: {made:?}").into());
    };
    let now = Utc::now();
    world.end_runbook(fix_id, "Completed", now).await?;

    assert_eq!(
        sweep(&world, now + Duration::minutes(19)).await?,
        still_watching(1)
    );
    assert_eq!(sweep(&world, now + Duration::minutes(21)).await?.failed, 1);

    let markdown = "⚠️ **Auto-remediation verification:** Runbook \"Restart checkout\" completed but the service did not recover within the verification window — escalation continues as normal.";
    let last = world.alert_feed().await?.pop();
    assert_eq!(last, Some(entry(markdown, RED_500)));
    assert_eq!(told(&world), [markdown]);
    Ok(())
}

#[tokio::test]
async fn an_incident_somebody_resolved_needs_no_more_watching() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.monitor_down().await?;
    let runbook = world.runbook("Restart checkout").await?;
    world
        .runbook_rule("Incident", "Checkout is down", runbook, true)
        .await?;
    let fix_id = fix_the_incident(&world).await?;
    let now = Utc::now();
    world.end_runbook(fix_id, "Completed", now).await?;
    // Closed sits below Resolved in the project's list, and is not flagged: it is over too.
    sqlx::query(
        r##"WITH closed AS (
               INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Closed', 'closed', '#22c55e', 4) RETURNING "_id"
           )
           UPDATE "Incident" SET "currentIncidentStateId" = (SELECT "_id" FROM closed)
           WHERE "_id" = $2"##,
    )
    .bind(world.project_id)
    .bind(world.incident_id)
    .execute(&world.pool)
    .await?;

    assert_eq!(sweep(&world, now).await?.verified, 1);

    let note = "The incident was resolved within the verification window.";
    assert_eq!(world.fix(fix_id).await?["verificationNote"], json!(note));
    assert_eq!(
        said(&world).await?,
        [entry(
            &format!("✅ **Auto-remediation verification:** {note}"),
            GREEN_500
        )]
    );
    // Whoever resolved it knows: no channel is told, and it is not resolved again.
    assert_eq!(told(&world), Vec::<String>::new());
    assert_eq!(world.incident_states().await?, []);
    Ok(())
}

/// A fix of `kind` that ran for the incident, its plan in `column`.
async fn ran(world: &World, kind: &str, column: &str, plan: Value) -> TestResult<Uuid> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "incidentId", "status",
               "executionMode", "suggestionType", "{column}", "verificationWindowMinutes",
               "verificationStatus", "verificationDeadlineAt", "autoResolveOnRecovery")
           VALUES (1, $1, $2, 'AutoExecuted', 'FullAuto', $3, $4, 20, 'Pending',
                   now() + interval '20 minutes', FALSE)
           RETURNING "_id""#
    )))
    .bind(world.project_id)
    .bind(world.incident_id)
    .bind(kind)
    .bind(plan)
    .fetch_one(&world.pool)
    .await?)
}

#[tokio::test]
async fn a_change_a_controller_puts_back_is_judged_when_the_window_ends() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.monitor_down().await?;
    let now = Utc::now();
    let fix_id = ran(
        &world,
        "CommandPlan",
        "commandPlan",
        json!({
            "executionStatus": "Completed",
            "commands": [{
                "sequence": 1,
                "stepType": "Kubectl",
                "runnerId": "8f0f2c55-3c22-4a5e-8f0e-6a5a1f2b3c4d",
                "kubernetesClusterId": "5d1b1c64-5f1f-4d1a-9a52-0d1f3a7d9b11",
                "command": "kubectl scale deployment/api --replicas=4 -n shop",
                "policyVerdict": "AutoApproved",
                "wasAutoExecuted": true,
                "execution": { "status": "Succeeded", "completedAt": now.to_rfc3339() },
                "gitOps": {
                    "controller": "Flux",
                    "ownerKind": "Kustomization",
                    "ownerName": "apps",
                    "ownerNamespace": "flux-system",
                    "evidence": "label kustomize.toolkit.fluxcd.io/name",
                    "objectKind": "deployment",
                    "objectName": "api",
                    "objectNamespace": "shop",
                    "putsBack": true,
                    "reconcilesOnItsOwn": true,
                    "summary": ""
                },
                "revertWatch": {
                    "kind": "deployment",
                    "name": "api",
                    "namespace": "shop",
                    "fields": [{ "path": "spec.replicas", "before": "2", "after": "4" }],
                    "capturedAt": now.to_rfc3339()
                }
            }]
        }),
    )
    .await?;
    world.bring_up(monitor).await?;

    // The service is back, and Flux may still take the change away.
    assert_eq!(
        sweep(&world, now + Duration::minutes(5)).await?,
        still_watching(1)
    );
    assert_eq!(
        sweep(&world, now + Duration::minutes(21)).await?.verified,
        1
    );
    assert_eq!(
        world.fix(fix_id).await?["verificationNote"],
        json!("The AI command remediation completed and the monitor(s) returned to an operational state within the verification window. Flux Kustomization \"apps\" (namespace flux-system) declares deployment/api and had not put the change back by the end of the window, but its next sync or upgrade will: make the same change where it is declared, so it lasts.")
    );
    Ok(())
}

#[tokio::test]
async fn a_fix_of_changes_through_mcp_servers_is_read_from_its_record() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let monitor = world.monitor_down().await?;
    let now = Utc::now();
    let plan = |statuses: &[&str]| {
        let calls: Vec<Value> = statuses
            .iter()
            .map(|status| {
                json!({
                    "serverId": "c8b1c0de-0000-4000-8000-000000000001",
                    "serverNameSnapshot": "AWS",
                    "toolName": "reboot_instance",
                    "arguments": {},
                    "status": status
                })
            })
            .collect();
        json!({ "calls": calls })
    };
    // Each case: how its calls stand, when it is looked at, and what is found.
    let cases = [
        (
            &["Succeeded", "Failed"][..],
            1,
            "Failed",
            "The fix through MCP servers did not complete — a change failed. Nothing was undone: review the changes that were made.",
        ),
        (
            &["Succeeded", "Running"][..],
            21,
            "Failed",
            "The fix through MCP servers did not complete within the verification window.",
        ),
        (
            &["Skipped"][..],
            1,
            "Skipped",
            "No change through an MCP server was made for this fix.",
        ),
        (
            &["Succeeded"][..],
            21,
            "Failed",
            "The fix through MCP servers was made but the service did not recover within the verification window — escalation continues as normal. Nothing was undone.",
        ),
    ];
    for (statuses, minutes, status, note) in cases {
        let fix_id = ran(&world, "McpToolCalls", "mcpToolCallPlan", plan(statuses)).await?;
        let report = sweep(&world, now + Duration::minutes(minutes)).await?;
        assert_eq!(report.settled(), 1, "{note}");
        let fix = world.fix(fix_id).await?;
        assert_eq!(fix["verificationStatus"], json!(status), "{note}");
        assert_eq!(fix["verificationNote"], json!(note));
    }
    // What was skipped is not said: there is nothing to say.
    assert_eq!(said(&world).await?.len(), 3);

    let still_made = ran(
        &world,
        "McpToolCalls",
        "mcpToolCallPlan",
        plan(&["Running"]),
    )
    .await?;
    assert_eq!(sweep(&world, now).await?, still_watching(1));
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "mcpToolCallPlan" = $2 WHERE "_id" = $1"#,
    )
    .bind(still_made)
    .bind(plan(&["Succeeded"]))
    .execute(&world.pool)
    .await?;
    world.bring_up(monitor).await?;
    assert_eq!(sweep(&world, now).await?.verified, 1);
    assert_eq!(
        world.fix(still_made).await?["verificationNote"],
        json!("The fix through MCP servers was made and the monitor(s) returned to an operational state within the verification window.")
    );
    Ok(())
}
