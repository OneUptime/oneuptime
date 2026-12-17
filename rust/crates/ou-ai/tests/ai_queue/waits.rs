//! What waits before it is investigated: for an AI rule's wait, or for the project's daily
//! limit to lift.

use chrono::{DateTime, Duration, Utc};
use ou_ai::ai_rules::RuleEntity;
use ou_ai::run_queue::{PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING};
use ou_ai::{
    catch_up_after_daily_limit, end_rule_waits, follow_changed_record, InvestigationTriggerOutcome,
    QueueingSkip,
};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::support::{fixture, minutes_ago, Failure, Fixture, SeedRun, TestResult};

impl Fixture {
    /// A rule that investigates what `pattern` matches, after `wait` minutes.
    async fn waiting_rule(&self, pattern: &str, wait: i32) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType", investigates, fixes, "titlePattern", "onlyIfOpenAfterMinutes")
               VALUES (1, $1, $2, 'Incident', TRUE, FALSE, $2, $3) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(pattern)
        .bind(wait)
        .fetch_one(&self.pool)
        .await?)
    }

    /// An incident created `age` minutes ago that waits until `wait_until`.
    async fn waiting(
        &self,
        title: &str,
        age: i64,
        wait_until: DateTime<Utc>,
    ) -> Result<Uuid, Failure> {
        let incident = self.incident(title).await?;
        sqlx::query(
            r#"UPDATE "Incident" SET "createdAt" = $2, "aiInvestigationWaitUntil" = $3 WHERE "_id" = $1"#,
        )
        .bind(incident)
        .bind(minutes_ago(age))
        .bind(wait_until)
        .execute(&self.pool)
        .await?;
        Ok(incident)
    }

    /// The incident's investigations, each with the wait it had; why it has none; whether it
    /// still waits.
    async fn state_of(
        &self,
        incident: Uuid,
    ) -> Result<(Vec<Option<i32>>, Option<Value>, bool), Failure> {
        let waits = sqlx::query_scalar(
            r#"SELECT "ruleWaitMinutes" FROM "AIRun" WHERE "triggeredByIncidentId" = $1 AND status = 'Queued'"#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await?;
        let row = sqlx::query(
            r#"SELECT "aiInvestigationDecision", "aiInvestigationWaitUntil" IS NOT NULL AS waits FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(incident)
        .fetch_one(&self.pool)
        .await?;
        Ok((
            waits,
            row.try_get("aiInvestigationDecision")?,
            row.try_get("waits")?,
        ))
    }
}

#[tokio::test]
async fn a_wait_that_is_over_is_decided_again() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    f.waiting_rule("down", 10).await?;
    let open = f.waiting("Checkout is down", 11, minutes_ago(1)).await?;
    let fixed = f.waiting("Search is down", 11, minutes_ago(1)).await?;
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#)
        .bind(fixed)
        .bind(f.resolved)
        .execute(&f.pool)
        .await?;
    // Renamed since: no rule matches it any more.
    let renamed = f.waiting("Search is slow", 11, minutes_ago(1)).await?;
    let still_waits = f
        .waiting("Login is down", 5, Utc::now() + Duration::minutes(5))
        .await?;

    assert_eq!(end_rule_waits(&f.starter()).await?, 3);

    assert_eq!(f.state_of(open).await?, (vec![Some(10)], None, false));
    for (incident, code) in [
        (fixed, "resolved_before_investigation"),
        (renamed, "no_investigation_rule_matched"),
    ] {
        let (runs, decision, waits) = f.state_of(incident).await?;
        assert!(runs.is_empty() && !waits);
        let decision = decision.ok_or("a reason is kept")?;
        assert_eq!(decision["code"], json!(code));
        assert_eq!(decision["decidedAfterWaitMinutes"], json!(10), "{decision}");
        assert!(
            decision["description"]
                .as_str()
                .is_some_and(|text| text.contains("wait 10 minutes")),
            "{decision}"
        );
    }
    let (runs, decision, waits) = f.state_of(still_waits).await?;
    assert!(runs.is_empty() && decision.is_none() && waits);
    Ok(())
}

#[tokio::test]
async fn a_change_of_the_record_moves_its_wait() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    f.waiting_rule("slow", 60).await?;
    f.waiting_rule("down", 2).await?;
    let slow = f
        .waiting("Search is slow", 5, minutes_ago(5) + Duration::minutes(30))
        .await?;
    let worse = f
        .waiting(
            "Checkout is down",
            5,
            minutes_ago(5) + Duration::minutes(30),
        )
        .await?;
    for incident in [slow, worse] {
        follow_changed_record(&f.starter(), f.project, RuleEntity::Incident, incident).await?;
    }
    // It waits as long as the rule it matches now says, since it was created.
    let minutes_left: i32 = sqlx::query_scalar(
        r#"SELECT (EXTRACT(EPOCH FROM "aiInvestigationWaitUntil" - "createdAt") / 60)::int FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(slow)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(minutes_left, 60);
    // The shorter wait is over: it is investigated at once.
    assert_eq!(f.state_of(worse).await?, (vec![Some(2)], None, false));
    Ok(())
}

#[tokio::test]
async fn what_stops_an_investigation_is_kept_on_the_record_with_its_facts() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let incident = f.incident("Checkout is down").await?;
    *f.ai.blocker.lock() = Some(PROVIDER_MISSING);
    let outcome = f
        .starter()
        .investigate_new(f.project, RuleEntity::Incident, incident, None)
        .await?;
    assert!(
        matches!(&outcome, InvestigationTriggerOutcome::Skipped { code, .. } if code == PROVIDER_MISSING),
        "{outcome:?}"
    );
    *f.ai.blocker.lock() = None;

    // Only the severities above the project's minimum are investigated.
    let minimum: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Outage', 'outage', '#ef4444', 0) RETURNING "_id""#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "incidentInvestigationMinimumSeverityId" = $2 WHERE "_id" = $1"#,
    )
    .bind(f.project)
    .bind(minimum)
    .execute(&f.pool)
    .await?;
    let incident = f.incident("Search is slow").await?;
    f.starter()
        .investigate_new(f.project, RuleEntity::Incident, incident, None)
        .await?;
    let (runs, decision, _) = f.state_of(incident).await?;
    let decision = decision.ok_or("a reason is kept")?;
    assert!(runs.is_empty());
    assert_eq!(
        (&decision["code"], &decision["facts"]),
        (
            &json!("severity_below_threshold"),
            &json!({"severityName": "Sev1", "minimumSeverityName": "Outage"})
        )
    );
    Ok(())
}

#[tokio::test]
async fn what_the_daily_limit_skipped_is_investigated_once_it_lifts() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    sqlx::query(r#"UPDATE "Project" SET "aiDailyTokenLimitReachedAt" = $2 WHERE "_id" = $1"#)
        .bind(f.project)
        .bind(Utc::now() - Duration::hours(26))
        .execute(&f.pool)
        .await?;
    let skipped = |title: &'static str| {
        let f = &f;
        async move {
            let incident = f.incident(title).await?;
            sqlx::query(
                r#"UPDATE "Incident" SET "aiInvestigationDecision" = '{"code": "project_daily_limit_reached"}' WHERE "_id" = $1"#,
            )
            .bind(incident)
            .execute(&f.pool)
            .await?;
            Ok::<_, Failure>(incident)
        }
    };
    let open = skipped("Checkout is down").await?;
    let investigated = skipped("Search is down").await?;
    let run = f
        .run(SeedRun {
            run_type: "Investigation",
            status: "Completed",
            incident: Some(investigated),
            attempts: 1,
            at: minutes_ago(90),
        })
        .await?;

    // The limit holds again: the record keeps its reason, and is asked about later.
    *f.ai.skip.lock() = Some(QueueingSkip {
        code: PROJECT_DAILY_LIMIT_REACHED,
        reason: String::new(),
        budget: None,
    });
    assert_eq!(catch_up_after_daily_limit(&f.starter()).await?, 0);
    assert!(f.state_of(open).await?.1.is_some());

    *f.ai.skip.lock() = None;
    assert_eq!(catch_up_after_daily_limit(&f.starter()).await?, 1);
    assert_eq!(f.state_of(open).await?, (vec![None], None, false));
    // Investigated since it was skipped: taken off the list, and not investigated again.
    assert_eq!(f.state_of(investigated).await?, (vec![], None, false));
    assert_eq!(f.status(run).await?.0, "Completed");

    // Work already waiting in the queue comes first.
    let next = skipped("Login is down").await?;
    assert_eq!(catch_up_after_daily_limit(&f.starter()).await?, 0);
    assert!(f.state_of(next).await?.1.is_some());
    Ok(())
}
