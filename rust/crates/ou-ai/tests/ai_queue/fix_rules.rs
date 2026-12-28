//! What the AI rules that fix do about an incident.

use std::sync::Arc;

use ou_ai::evaluate_rules_for_incident;
use ou_db_pg::{
    install_server_service, PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{fixture, Failure, Fixture, TestResult};

/// A rule that fixes, and the runbooks it names.
struct SeedRule<'a> {
    name: &'a str,
    action: &'a str,
    mode: &'a str,
    runbooks: &'a [Uuid],
}

impl Fixture {
    async fn runbook(&self, name: &str, is_enabled: bool) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "Runbook" (version, "projectId", name, slug, "isEnabled", steps)
               VALUES (1, $1, $2, $3, $4, $5) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(name)
        .bind(format!("runbook-{}", Uuid::new_v4().simple()))
        .bind(is_enabled)
        .bind(json!([{"id": "1", "title": "Restart", "type": "Manual", "order": 1}]))
        .fetch_one(&self.pool)
        .await?)
    }

    async fn fixing_rule(&self, seed: SeedRule<'_>) -> Result<Uuid, Failure> {
        let rule: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType", fixes, "remediationAction", "executionMode")
               VALUES (1, $1, $2, 'Incident', TRUE, $3, $4) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(seed.name)
        .bind(seed.action)
        .bind(seed.mode)
        .fetch_one(&self.pool)
        .await?;
        for runbook in seed.runbooks {
            sqlx::query(
                r#"INSERT INTO "AutoRemediationRuleRunbook" ("autoRemediationRuleId", "runbookId") VALUES ($1, $2)"#,
            )
            .bind(rule)
            .bind(runbook)
            .execute(&self.pool)
            .await?;
        }
        Ok(rule)
    }

    /// Each fix of the incident: its status and its runbook's run.
    async fn fixes(&self, incident: Uuid) -> Result<Vec<(String, Option<Uuid>)>, Failure> {
        Ok(sqlx::query_as(
            r#"SELECT status, "runbookExecutionId" FROM "AutoRemediationSuggestion" WHERE "incidentId" = $1 ORDER BY "createdAt", "runbookNameSnapshot""#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await?)
    }

    async fn feed(&self, incident: Uuid) -> Result<Vec<String>, Failure> {
        Ok(sqlx::query_scalar(
            r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1 ORDER BY "createdAt""#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await?)
    }
}

fn reasons(entries: &[Value]) -> Vec<&str> {
    entries
        .iter()
        .filter_map(|entry| entry["reason"].as_str())
        .collect()
}

#[tokio::test]
async fn a_rule_starts_its_runbook_once() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let runbook = f.runbook("Restart checkout", true).await?;
    f.fixing_rule(SeedRule {
        name: "Restart it",
        action: "Runbooks",
        mode: "FullAuto",
        runbooks: &[runbook],
    })
    .await?;
    let incident = f.incident("Checkout is down").await?;
    let audit_log = Arc::new(RecordingAuditEmitter::default());
    let config = PgServiceConfig {
        audit_emitter: Some(audit_log.clone()),
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(f.pool.clone(), None));
    install_server_service(Arc::new(PgService::new(executor, config)));

    let decided = evaluate_rules_for_incident(&f.pool, f.project, incident).await?;
    // A rule that runs its runbooks every time does not let OneUptime AI fix the incident on
    // what it is linked to, and the card says so first.
    assert_eq!(
        reasons(&decided.entries),
        ["NoAiFixRuleMatched", "RuleRunbookStarted"]
    );
    assert_eq!(decided.entries[1]["runbookName"], json!("Restart checkout"));
    let [execution] = decided.started_runbook_execution_ids[..] else {
        return Err("one runbook runs".into());
    };
    assert_eq!(
        f.fixes(incident).await?,
        vec![("AutoExecuted".to_string(), Some(execution))]
    );
    // It is on the queue the runbook workers take their work from.
    let queued: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs" WHERE queue = 'Runbook' AND payload->>'runbookExecutionId' = $1"#,
    )
    .bind(execution.to_string())
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(queued, 1);
    // The audit log has the run as OneUptime's.
    let recorded: Vec<(String, String, String)> = (audit_log.events().into_iter())
        .filter(|event| event.table_name == "RunbookExecution")
        .map(|event| (event.operation, event.record_id, event.actor_type))
        .collect();
    let started = (
        "create".to_string(),
        execution.to_string(),
        "System".to_string(),
    );
    assert_eq!(recorded, vec![started]);
    assert_eq!(
        f.feed(incident).await?,
        vec!["⚡ **AI rule \"Restart it\" automatically started runbook \"Restart checkout\".** Follow its progress on the runbook execution page."]
    );

    // Asked again - after the investigation, or by Try again - the rule does nothing more.
    let again = evaluate_rules_for_incident(&f.pool, f.project, incident).await?;
    assert_eq!(
        reasons(&again.entries),
        ["NoAiFixRuleMatched", "RuleAlreadyProposed"]
    );
    assert_eq!(f.fixes(incident).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_rule_that_leaves_the_fix_to_oneuptime_ai_queues_its_pick_and_starts_nothing_itself(
) -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let runbooks = [
        f.runbook("Fail over", true).await?,
        f.runbook("Drop the cache", true).await?,
    ];
    f.fixing_rule(SeedRule {
        name: "Let AI fix it",
        action: "OneUptimeAI",
        mode: "FullAuto",
        runbooks: &runbooks,
    })
    .await?;
    let runs = |table: &'static str| {
        let pool = f.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
                r#"SELECT COUNT(*) FROM "{table}""#
            )))
            .fetch_one(&pool)
            .await
        }
    };

    // With no LLM provider, OneUptime AI cannot pick: nothing is made.
    let incident = f.incident("Checkout is down").await?;
    let decided = evaluate_rules_for_incident(&f.pool, f.project, incident).await?;
    assert_eq!(
        reasons(&decided.entries),
        [
            "ClusterNoneLinked",
            "ResourceNoneLinked",
            "RuleMatchedAiFix",
            "RuleSkippedNoLlmProvider"
        ]
    );
    assert!(f.fixes(incident).await?.is_empty());
    assert_eq!(runs("AIRun").await?, 0);

    // With one, the rule's fix waits for OneUptime AI's pick, and its run is queued; none of the
    // runbooks is started in its stead.
    let provider = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "name", "slug", "llmType", "modelName", "projectId", "isGlobalLlm", "isDefault")
           VALUES ($1, 1, 'Project model', $2, 'OpenAI', 'gpt-test', $3, FALSE, TRUE)"#,
    )
    .bind(provider)
    .bind(format!("llm-{provider}"))
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    let incident = f.incident("Checkout is down again").await?;
    let decided = evaluate_rules_for_incident(&f.pool, f.project, incident).await?;
    assert_eq!(
        reasons(&decided.entries),
        [
            "ClusterNoneLinked",
            "ResourceNoneLinked",
            "RuleMatchedAiFix",
            "RuleAiPickingRunbook"
        ]
    );
    assert_eq!(
        f.fixes(incident).await?,
        vec![("Planning".to_string(), None)]
    );
    let queued: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT r."runType", r.status FROM "AIRun" r
             JOIN "AutoRemediationSuggestion" s ON s."aiRunId" = r."_id"
                  AND r."triggeredByAutoRemediationSuggestionId" = s."_id"
            WHERE s."incidentId" = $1"#,
    )
    .bind(incident)
    .fetch_all(&f.pool)
    .await?;
    assert_eq!(
        queued,
        vec![("RemediationPlan".to_string(), "Queued".to_string())]
    );
    assert_eq!(runs("RunbookExecution").await?, 0);
    Ok(())
}

#[tokio::test]
async fn a_rule_proposes_what_it_may_not_start() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let runbook = f.runbook("Restart checkout", true).await?;
    let off = f.runbook("Old steps", false).await?;
    f.fixing_rule(SeedRule {
        name: "A asks first",
        action: "Runbooks",
        mode: "Suggest",
        runbooks: &[runbook],
    })
    .await?;
    let eager = f
        .fixing_rule(SeedRule {
            name: "B starts too many",
            action: "Runbooks",
            mode: "FullAuto",
            runbooks: &[runbook],
        })
        .await?;
    // Its three of the last hour, on other incidents.
    for _ in 0..3 {
        let other = f.incident("Another one").await?;
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (version, "projectId", "autoRemediationRuleId", "incidentId", status, "executionMode", "suggestionType")
               VALUES (1, $1, $2, $3, 'AutoExecuted', 'FullAuto', 'Runbook')"#,
        )
        .bind(f.project)
        .bind(eager)
        .bind(other)
        .execute(&f.pool)
        .await?;
    }
    f.fixing_rule(SeedRule {
        name: "C names one turned off",
        action: "Runbooks",
        mode: "FullAuto",
        runbooks: &[off],
    })
    .await?;
    let incident = f.incident("Checkout is down").await?;
    let decided = evaluate_rules_for_incident(&f.pool, f.project, incident).await?;
    assert_eq!(
        reasons(&decided.entries),
        [
            "NoAiFixRuleMatched",
            "RuleRunbookProposed",
            "RuleRunbookProposedByCircuitBreaker",
            "RuleRunbookNotStarted"
        ]
    );
    assert_eq!(
        f.fixes(incident).await?,
        vec![
            ("Suggested".to_string(), None),
            ("Suggested".to_string(), None)
        ]
    );
    assert!(decided.started_runbook_execution_ids.is_empty());
    assert!(f
        .feed(incident)
        .await?
        .iter()
        .any(|line| line.contains("runbook \"Old steps\" could not be started")),);
    Ok(())
}

/// Of incidents that come at the same moment, three get the runbook of a rule that runs it every
/// time, and for the others it is proposed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rule_starts_three_runbooks_in_an_hour_also_when_many_incidents_come_at_once(
) -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let runbook = f.runbook("Restart checkout", true).await?;
    f.fixing_rule(SeedRule {
        name: "Restart it",
        action: "Runbooks",
        mode: "FullAuto",
        runbooks: &[runbook],
    })
    .await?;
    let mut incidents = Vec::new();
    for number in 1..=10 {
        incidents.push(f.incident(&format!("Checkout {number} is down")).await?);
    }
    let decided = futures::future::try_join_all(
        incidents
            .iter()
            .map(|incident| evaluate_rules_for_incident(&f.pool, f.project, *incident)),
    )
    .await?;

    let said: Vec<&str> = decided
        .iter()
        .flat_map(|decided| reasons(&decided.entries))
        .collect();
    let count = |reason: &str| said.iter().filter(|said| **said == reason).count();
    assert_eq!(count("RuleRunbookStarted"), 3);
    assert_eq!(count("RuleRunbookProposedByCircuitBreaker"), 7);
    let mut fixes = Vec::new();
    for incident in incidents {
        fixes.extend(f.fixes(incident).await?);
    }
    let count = |status: &str, runs: bool| {
        let is_it = |fix: &&(String, Option<Uuid>)| fix.0 == status && fix.1.is_some() == runs;
        fixes.iter().filter(is_it).count()
    };
    assert_eq!(count("AutoExecuted", true), 3);
    assert_eq!(count("Suggested", false), 7);
    let runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution""#)
        .fetch_one(&f.pool)
        .await?;
    assert_eq!(runs, 3);
    Ok(())
}

#[tokio::test]
async fn rules_that_do_not_fix_say_so() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let incident = f.incident("Checkout is down").await?;
    let reason = || async {
        let decided = evaluate_rules_for_incident(&f.pool, f.project, incident).await?;
        Ok::<_, Failure>(decided.entries)
    };
    assert_eq!(
        reasons(&reason().await?),
        ["ClusterNoneLinked", "ResourceNoneLinked"]
    );

    let rule = f
        .fixing_rule(SeedRule {
            name: "Payments only",
            action: "Runbooks",
            mode: "FullAuto",
            runbooks: &[],
        })
        .await?;
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "titlePattern" = 'Payments' WHERE "_id" = $1"#)
        .bind(rule)
        .execute(&f.pool)
        .await?;
    assert_eq!(
        reason().await?,
        vec![json!({"lane": "Rule", "reason": "NotMatchedByAnyRule", "rulesChecked": 1})]
    );

    sqlx::query(
        r#"UPDATE "AutoRemediationRule" SET "titlePattern" = NULL, fixes = FALSE, investigates = TRUE WHERE "_id" = $1"#,
    )
    .bind(rule)
    .execute(&f.pool)
    .await?;
    assert_eq!(
        reason().await?,
        vec![json!({
            "lane": "Rule", "reason": "MatchedRulesDoNotFix", "rulesChecked": 1,
            "ruleId": rule.to_string(), "ruleName": "Payments only",
        })]
    );

    sqlx::query(r#"UPDATE "AutoRemediationRule" SET fixes = TRUE WHERE "_id" = $1"#)
        .bind(rule)
        .execute(&f.pool)
        .await?;
    assert_eq!(
        reasons(&reason().await?),
        ["NoAiFixRuleMatched", "RuleHasNoRunbooks"]
    );
    Ok(())
}

#[tokio::test]
async fn runbooks_switched_off_blocks_full_auto_runbook_starts_and_ai_runbook_picking() -> TestResult
{
    let f = ou_testkit::or_skip!(fixture().await?);
    let runbook = f.runbook("Restart Checkout", true).await?;
    let rule = f
        .fixing_rule(SeedRule {
            name: "Auto restart",
            action: "Runbooks",
            mode: "FullAuto",
            runbooks: &[runbook],
        })
        .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "serverProducts")
           VALUES ($1, 1, '{"off":["runbooks"]}'::jsonb)
           ON CONFLICT ("_id") DO UPDATE SET "serverProducts" = '{"off":["runbooks"]}'::jsonb"#,
    )
    .bind(Uuid::nil())
    .execute(&f.pool)
    .await?;

    // 1. FullAuto Runbooks rule must not start a RunbookExecution and must post the switched-off feed item.
    let inc1 = f.incident("Checkout timeout").await?;
    let decided = evaluate_rules_for_incident(&f.pool, f.project, inc1).await?;
    assert!(decided.started_runbook_execution_ids.is_empty());
    let execs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RunbookExecution""#)
        .fetch_one(&f.pool)
        .await?;
    assert_eq!(execs, 0);
    let feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1"#,
    )
    .bind(inc1)
    .fetch_all(&f.pool)
    .await?;
    assert!(
        feeds
            .iter()
            .any(|text| text.contains("was not started")
                && text.contains("Runbooks is switched off")),
        "expected switched-off feed message, got {feeds:?}"
    );

    // 2. With the rule off and an LLM provider configured, AI must not queue a RemediationPlan run to pick a runbook.
    sqlx::query(r#"UPDATE "AutoRemediationRule" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(rule)
        .execute(&f.pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "isDefault")
           VALUES ($1, 1, $2, 'Default LLM', 'default-llm', 'OpenAI', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    let inc2 = f.incident("API latency spike").await?;
    let _ = evaluate_rules_for_incident(&f.pool, f.project, inc2).await?;
    let plans: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun" WHERE "triggeredByIncidentId" = $1 AND "runType" = 'RemediationPlan'"#,
    )
    .bind(inc2)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(
        plans, 0,
        "must not queue RemediationPlan while Runbooks is off"
    );
    Ok(())
}
