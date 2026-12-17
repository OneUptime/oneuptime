//! What the AI rules that fix do about an incident.

use ou_ai::evaluate_rules_for_incident;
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

    let decided = evaluate_rules_for_incident(&f.pool, f.project, incident).await?;
    assert_eq!(reasons(&decided.entries), ["RuleRunbookStarted"]);
    assert_eq!(decided.entries[0]["runbookName"], json!("Restart checkout"));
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
    assert_eq!(
        f.feed(incident).await?,
        vec!["⚡ **AI rule \"Restart it\" automatically started runbook \"Restart checkout\".** Follow its progress on the runbook execution page."]
    );

    // Asked again - after the investigation, or by Try again - the rule does nothing more.
    let again = evaluate_rules_for_incident(&f.pool, f.project, incident).await?;
    assert_eq!(reasons(&again.entries), ["RuleAlreadyProposed"]);
    assert_eq!(f.fixes(incident).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn the_runbooks_oneuptime_ai_was_to_pick_from_are_not_started_for_it() -> TestResult {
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
    let incident = f.incident("Checkout is down").await?;
    let decided = evaluate_rules_for_incident(&f.pool, f.project, incident).await?;
    assert_eq!(reasons(&decided.entries), ["RuleAiRunNotStarted"]);
    assert!(f.fixes(incident).await?.is_empty());
    let runs: i64 = sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "RunbookExecution") + (SELECT COUNT(*) FROM "AIRun")"#,
    )
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(runs, 0);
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

#[tokio::test]
async fn rules_that_do_not_fix_say_so() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let incident = f.incident("Checkout is down").await?;
    let reason = || async {
        let decided = evaluate_rules_for_incident(&f.pool, f.project, incident).await?;
        Ok::<_, Failure>(decided.entries)
    };
    assert_eq!(reasons(&reason().await?), ["NoRulesConfigured"]);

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
    assert_eq!(reasons(&reason().await?), ["RuleHasNoRunbooks"]);
    Ok(())
}
