//! The alert of an issue that is no longer open: resolved, once, also when the database does not
//! take it at first (#18835).

use crate::opened_issues::{harness, job_of};
use crate::support::{at, Harness, TestResult};
use ou_db_pg::{find_table, DeleteBy, InteractionProps};
use ou_domain_platform::data_security::discovery::discover_project;
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_domain_platform::data_security::issue_alerts::ISSUES_CLOSED_JOB;
use ou_domain_platform::data_security::opened_issues::ISSUES_OPENED_JOB;
use ou_domain_platform::testing::refused_writes::{refuse_inserts, PASSES};
use serde_json::{json, Value};
use uuid::Uuid;

/// Nobody on the internet reads the store any more, or everybody does.
async fn make_public(h: &Harness, is_public: bool) -> TestResult {
    h.run(&[&format!(
        r#"UPDATE "DataStore" SET "posture" = "posture" ||
             '{{"publicRead": {is_public}, "blockPublicAccess": {}}}'"#,
        !is_public
    )])
    .await
}

/// Each alert about the public store: its state, and what its issue's timeline says of it since it
/// was raised, while the issue is there.
async fn alerts(h: &Harness) -> TestResult<Vec<Value>> {
    h.read(
        r#"SELECT state."name" AS "state",
                  (SELECT jsonb_agg(feed."feedInfoInMarkdown" ORDER BY feed."createdAt")
                   FROM "DataSecurityIssueFeed" feed
                   WHERE 'data-security-issue:' || feed."dataSecurityIssueId" = alert."seriesFingerprint"
                     AND feed."dataSecurityIssueFeedEventType" IN ('AlertRaised', 'AlertResolved')
                     AND feed."feedInfoInMarkdown" NOT LIKE 'An alert was raised%') AS "lines"
           FROM "Alert" alert
           JOIN "AlertState" state ON state."_id" = alert."currentAlertStateId"
           WHERE alert."title" LIKE '%Anyone on the internet can read it%'"#,
    )
    .await
}

fn alert(state: &str, lines: &[&str]) -> Vec<Value> {
    let lines = (!lines.is_empty()).then_some(lines);
    vec![json!({ "state": state, "lines": lines })]
}

/// The database refuses the end of the alert about the public store in the next `times` tries.
async fn refuse_its_end(h: &Harness, times: u32) -> TestResult {
    let alert: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Alert" WHERE "title" LIKE '%Anyone on the internet can read it%'"#,
    )
    .fetch_one(&h.pool)
    .await?;
    let about = alert.to_string();
    refuse_inserts(&h.pool, "AlertStateTimeline", &about, times, PASSES).await?;
    Ok(())
}

#[tokio::test]
async fn the_alert_of_an_issue_whose_check_passes_is_resolved_once_the_database_takes_it(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.evaluate(at("2026-12-17T08:00:00Z")).await?;
    assert_eq!(alerts(&h).await?, alert("Identified", &[]));

    // The evaluation that closes the issue ends well, whatever becomes of the alert.
    make_public(&h, false).await?;
    refuse_its_end(&h, 2).await?;
    let fixed = evaluate_project(&h.deps, h.project, at("2026-12-17T09:00:00Z")).await?;
    assert!(fixed.closed > 0);
    let job = job_of(&h, ISSUES_CLOSED_JOB).await?;
    let could_not = "OneUptime could not resolve this issue's alert. Resolve it yourself, so that nobody is paged for it any more.";
    for (attempt, lines) in [(1, vec![]), (2, vec![could_not])] {
        let tried = h.job_on_try(ISSUES_CLOSED_JOB, job.clone(), (attempt, 2));
        assert!(tried.await.is_err(), "try {attempt}");
        assert_eq!(alerts(&h).await?, alert("Identified", &lines));
    }
    let resolved =
        "Its alert was resolved, so nobody is paged for it any more: its check passes now.";
    for _ in 0..2 {
        h.job(ISSUES_CLOSED_JOB, job.clone()).await?;
        assert_eq!(alerts(&h).await?, alert("Resolved", &[could_not, resolved]));
    }
    Ok(())
}

#[tokio::test]
async fn the_alert_of_an_archived_store_is_resolved_later_when_it_could_not_be_at_once(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.run(&[r#"UPDATE "DataStore" SET "discoveredFrom" = 'Cloud inventory'"#])
        .await?;
    h.evaluate(at("2026-12-17T08:00:00Z")).await?;

    // The store is archived, and the database takes none of its issues' ends: they are left to
    // the next discovery, and nothing else of the store is done again.
    h.run(&[
        r#"CREATE FUNCTION "refuse_ends"() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'too many connections' USING ERRCODE = '53300'; END $$"#,
        r#"CREATE TRIGGER "refuse_ends" BEFORE UPDATE ON "DataSecurityIssue" FOR EACH ROW
           WHEN (NEW."status" = 'Resolved') EXECUTE FUNCTION "refuse_ends"()"#,
    ])
    .await?;
    let gone = discover_project(&h.deps, h.project, at("2026-12-17T09:00:00Z")).await?;
    assert_eq!(gone.archived, 1);
    assert_eq!(h.run_waiting(ISSUES_CLOSED_JOB).await?, 0);
    h.run(&[r#"DROP TRIGGER "refuse_ends" ON "DataSecurityIssue""#])
        .await?;
    let again = discover_project(&h.deps, h.project, at("2026-12-17T09:15:00Z")).await?;
    assert_eq!(again.archived, 0);

    let job = job_of(&h, ISSUES_CLOSED_JOB).await?;
    refuse_its_end(&h, 1).await?;
    let tried = h.job_on_try(ISSUES_CLOSED_JOB, job.clone(), (1, 5)).await;
    assert!(tried.is_err(), "{tried:?}");
    assert_eq!(alerts(&h).await?, alert("Identified", &[]));
    h.job_on_try(ISSUES_CLOSED_JOB, job, (2, 5)).await?;
    assert_eq!(
        alerts(&h).await?,
        alert(
            "Resolved",
            &["Its alert was resolved, so nobody is paged for it any more: its store was archived."]
        )
    );
    Ok(())
}

#[tokio::test]
async fn the_alerts_of_a_deleted_store_are_resolved_though_its_issues_are_gone() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.evaluate(at("2026-12-17T08:00:00Z")).await?;
    let store: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "DataStore""#)
        .fetch_one(&h.pool)
        .await?;
    let stores = find_table("DataStore").ok_or("no such table")?;
    let delete = DeleteBy::by_id(store, InteractionProps::root());
    h.deps.service.delete_by(stores, delete).await?;
    h.run_waiting(ISSUES_CLOSED_JOB).await?;
    let open = h
        .read(
            r#"SELECT alert."title" FROM "Alert" alert
               JOIN "AlertState" state ON state."_id" = alert."currentAlertStateId"
               WHERE state."name" <> 'Resolved'"#,
        )
        .await?;
    assert_eq!(open, Vec::<Value>::new());
    Ok(())
}

#[tokio::test]
async fn an_issue_that_is_open_again_by_then_keeps_its_alert() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.evaluate(at("2026-12-17T08:00:00Z")).await?;
    make_public(&h, false).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T09:00:00Z")).await?;
    let job = job_of(&h, ISSUES_CLOSED_JOB).await?;
    make_public(&h, true).await?;
    h.evaluate(at("2026-12-17T10:00:00Z")).await?;
    h.job(ISSUES_CLOSED_JOB, job).await?;
    // It is the one it had: no second one was raised for the same exposure.
    assert_eq!(alerts(&h).await?, alert("Identified", &[]));
    Ok(())
}

#[tokio::test]
async fn an_alert_raised_as_its_issue_closed_is_resolved() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    evaluate_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    let job = job_of(&h, ISSUES_OPENED_JOB).await?;
    h.run_waiting(ISSUES_OPENED_JOB).await?;
    // The server stops before the issue links to its alert, and its check passes before the job
    // is tried again.
    h.run(&[r#"UPDATE "DataSecurityIssue" SET "alertId" = NULL"#])
        .await?;
    make_public(&h, false).await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T09:00:00Z")).await?;
    assert_eq!(h.run_waiting(ISSUES_CLOSED_JOB).await?, 0);
    h.job(ISSUES_OPENED_JOB, job).await?;
    assert_eq!(
        alerts(&h).await?,
        alert(
            "Resolved",
            &["Its alert was resolved, so nobody is paged for it any more: it closed while its alert was being raised."]
        )
    );
    Ok(())
}
