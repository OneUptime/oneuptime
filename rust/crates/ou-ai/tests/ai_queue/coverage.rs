//! Live PostgreSQL tests for alert `InvestigationCoverage` (#14876): coalescing overlapping
//! alert investigations on the same monitor/criteria or episode, skipping private alerts and
//! projects with read-audience narrowing, sharing the completed report onto covered alerts, and
//! handing off every covered alert to auto-remediation on settlement.

use chrono::Utc;
use ou_ai::ai_rules::RuleEntity;
use ou_ai::investigation_coverage::{
    load_covered_alerts_prompt_section, post_report_to_covered_alerts, read_covered_alert_ids,
    COVERED_BY_INVESTIGATION_CODE,
};
use ou_ai::run_queue::hand_off_settled_investigation;
use ou_ai::{apply_rules_to_new_record, InvestigationTriggerOutcome};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{fixture, TestResult};

async fn seed_alert_infra(
    pool: &sqlx::PgPool,
    project: Uuid,
) -> Result<(Uuid, Uuid, Uuid), Box<dyn std::error::Error>> {
    sqlx::query(
        r#"UPDATE "Project"
              SET "enableAutomaticAlertInvestigation" = TRUE,
                  "enableAutomaticAlertRemediation" = TRUE
            WHERE "_id" = $1"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    let state: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertState" (version, "projectId", name, color, "order", "isCreatedState", "isResolvedState")
           VALUES (1, $1, 'Firing', '#ef4444', 1, TRUE, FALSE) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let severity: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Critical', 'critical', '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let monitor_status: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES (1, $1, 'Operational', 'operational', '#22c55e', TRUE, 1) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    let monitor: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES (1, $1, 'Checkout Latency', 'checkout-latency', 'Metrics', $2) RETURNING "_id""#,
    )
    .bind(project)
    .bind(monitor_status)
    .fetch_one(pool)
    .await?;
    Ok((state, severity, monitor))
}

#[allow(clippy::too_many_arguments)]
async fn seed_alert(
    pool: &sqlx::PgPool,
    project: Uuid,
    state: Uuid,
    severity: Uuid,
    monitor: Uuid,
    number: i32,
    title: &str,
    criteria_id: &str,
    is_private: bool,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Alert" (
               version, "projectId", title, "currentAlertStateId", "alertSeverityId",
               "monitorId", "alertNumber", "alertNumberWithPrefix", "createdCriteriaId",
               "isPrivate", "seriesLabels"
           )
           VALUES (1, $1, $2, $3, $4, $5, $6, $7, $8, $9, '{"pod":"api-1"}'::jsonb)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(title)
    .bind(state)
    .bind(severity)
    .bind(monitor)
    .bind(number)
    .bind(format!("ALR-{number}"))
    .bind(criteria_id)
    .bind(is_private)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn overlapping_alerts_coalesce_share_report_and_hand_off_to_rules() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let (state, severity, monitor) = seed_alert_infra(&f.pool, f.project).await?;

    let alert1 = seed_alert(
        &f.pool,
        f.project,
        state,
        severity,
        monitor,
        101,
        "High p99 latency on pod-a",
        "crit-p99",
        false,
    )
    .await?;
    let starter = f.starter();
    let outcome1 = starter
        .investigate_new(f.project, RuleEntity::Alert, alert1, None)
        .await?;
    let InvestigationTriggerOutcome::Queued { run_id: run1 } = outcome1 else {
        return Err(format!("expected alert1 to queue a new run, got {outcome1:?}").into());
    };
    apply_rules_to_new_record(&f.pool, f.project, RuleEntity::Alert, alert1, true).await?;

    // Second alert of same monitor + criteria joins run1 instead of queueing a second AIRun.
    let alert2 = seed_alert(
        &f.pool,
        f.project,
        state,
        severity,
        monitor,
        102,
        "High p99 latency on pod-b",
        "crit-p99",
        false,
    )
    .await?;
    let outcome2 = starter
        .investigate_new(f.project, RuleEntity::Alert, alert2, None)
        .await?;
    assert!(
        outcome2.is_queued(),
        "covered alert must hold rules waiting"
    );
    assert_eq!(
        outcome2,
        InvestigationTriggerOutcome::Covered {
            covering_run_id: run1,
            covering_alert_id: alert1,
        }
    );
    apply_rules_to_new_record(
        &f.pool,
        f.project,
        RuleEntity::Alert,
        alert2,
        outcome2.is_queued(),
    )
    .await?;

    // Verify AIRun.coveredAlertIds and Alert.aiInvestigationDecision.
    assert_eq!(read_covered_alert_ids(&f.pool, run1).await?, vec![alert2]);
    let decision: Value =
        sqlx::query_scalar(r#"SELECT "aiInvestigationDecision" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert2)
            .fetch_one(&f.pool)
            .await?;
    assert_eq!(decision["code"], json!(COVERED_BY_INVESTIGATION_CODE));
    assert_eq!(decision["coveringRunId"], json!(run1.to_string()));
    assert_eq!(decision["coveringAlertNumber"], json!("ALR-101"));

    // Prompt section includes covered alert details.
    let prompt_section = load_covered_alerts_prompt_section(&f.pool, f.project, run1)
        .await
        .ok_or("expected covered alerts prompt section")?;
    assert!(prompt_section.contains("ALR-102"), "{prompt_section}");
    assert!(
        prompt_section.contains("High p99 latency on pod-b"),
        "{prompt_section}"
    );

    // Private alert on the same monitor must NEVER be coalesced.
    let private_alert = seed_alert(
        &f.pool,
        f.project,
        state,
        severity,
        monitor,
        103,
        "Private latency alert",
        "crit-p99",
        true,
    )
    .await?;
    let private_outcome = starter
        .investigate_new(f.project, RuleEntity::Alert, private_alert, None)
        .await?;
    assert!(
        matches!(private_outcome, InvestigationTriggerOutcome::Queued { .. }),
        "private alert must start its own run, got {private_outcome:?}"
    );

    // Sharing the completed report posts RootCause feed + internal note onto alert2 with lead.
    post_report_to_covered_alerts(
        &f.pool,
        f.project,
        run1,
        alert1,
        "**Root Cause:** Downstream DB connection pool saturated.",
        Utc::now(),
    )
    .await;
    let feed_md: String =
        sqlx::query_scalar(r#"SELECT "feedInfoInMarkdown" FROM "AlertFeed" WHERE "alertId" = $1"#)
            .bind(alert2)
            .fetch_one(&f.pool)
            .await?;
    assert!(feed_md.contains("ALR-101"), "{feed_md}");
    assert!(feed_md.contains("connection pool saturated"), "{feed_md}");
    let note_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AlertInternalNote" WHERE "alertId" = $1"#)
            .bind(alert2)
            .fetch_one(&f.pool)
            .await?;
    assert_eq!(note_count, 1);

    // Handing off settled run1 evaluates auto-remediation decisions for BOTH alert1 and alert2!
    hand_off_settled_investigation(&f.pool, run1).await;
    for alert_id in [alert1, alert2] {
        let stage: String = sqlx::query_scalar(
            r#"SELECT stage FROM "AutoRemediationDecision" WHERE "alertId" = $1"#,
        )
        .bind(alert_id)
        .fetch_one(&f.pool)
        .await?;
        assert_eq!(
            stage, "Evaluated",
            "covered alert {alert_id} must be handed off to auto-remediation"
        );
    }

    // Adding read-audience narrowing stops coalescing for subsequent alerts.
    let team: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Restricted', 'restricted') RETURNING "_id""#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, scope, "isBlockPermission")
           VALUES (1, $1, $2, 'ReadAlert', 'Owned', FALSE)"#,
    )
    .bind(f.project)
    .bind(team)
    .execute(&f.pool)
    .await?;
    let alert4 = seed_alert(
        &f.pool,
        f.project,
        state,
        severity,
        monitor,
        104,
        "After narrowing alert",
        "crit-p99",
        false,
    )
    .await?;
    let outcome4 = starter
        .investigate_new(f.project, RuleEntity::Alert, alert4, None)
        .await?;
    assert!(
        matches!(outcome4, InvestigationTriggerOutcome::Queued { .. }),
        "narrowed project must not coalesce alerts, got {outcome4:?}"
    );
    Ok(())
}
