//! A run keeps the place of the level it is on, and none before its first one begins, whoever
//! writes it (#18067).

use crate::on_call_world::{
    run_sql, signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, DAN, PROJECT,
};
use axum::http::{Method, StatusCode};
use ou_db_pg::InteractionProps;
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageRequest, DirectPageTargets, DirectPageWorkflow,
};
use serde_json::json;
use uuid::Uuid;

/// Keeps the place that each run has as it is written.
const KEEP_PLACES: &str = r#"
    CREATE TABLE "RunsWritten" ("place" integer);
    CREATE FUNCTION keep_place() RETURNS trigger LANGUAGE plpgsql AS
    $$ BEGIN
        INSERT INTO "RunsWritten" VALUES (NEW."lastExecutedEscalationRuleOrder");
        RETURN NEW;
    END $$;
    CREATE TRIGGER keep_place AFTER INSERT ON "OnCallDutyPolicyExecutionLog"
    FOR EACH ROW EXECUTE FUNCTION keep_place();"#;

/// Whether `whoever` has just written one run, without a place.
async fn wrote_a_run_without_place(w: &OnCallWorld, whoever: &str) -> TestResult {
    w.settle().await;
    let places: Vec<Option<i32>> =
        sqlx::query_scalar(r#"DELETE FROM "RunsWritten" RETURNING "place""#)
            .fetch_all(&w.pool)
            .await?;
    assert_eq!(places, [None::<i32>], "{whoever}");
    Ok(())
}

/// Pages Cat about the record, as the workflow "Escalate outages" does.
async fn page_cat(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult {
    let id = record.to_string();
    w.engine()
        .start_direct_page(DirectPageRequest {
            project_id: PROJECT.to_string(),
            about: match kind {
                Kind::Alert => DirectPageAbout::Alert { id },
                _ => DirectPageAbout::Incident { id },
            },
            title: "Checkout down".to_string(),
            targets: DirectPageTargets {
                user_ids: vec![CAT.to_string()],
                ..DirectPageTargets::default()
            },
            asked: DirectPageAsk::default(),
            workflow: Some(DirectPageWorkflow {
                id: Uuid::new_v4().to_string(),
                name: "Escalate outages".to_string(),
            }),
            is_observer_page: false,
        })
        .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_writes_a_run_gives_it_no_place_before_its_first_level() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let payments = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let database = w.policy("Database", &[(&[BOB], 30)]).await?;
    let search = w.policy("Search", &[(&[DAN], 30)]).await?;
    w.page_again_after(payments, 10).await?;
    run_sql(&w.pool, KEEP_PLACES.to_string()).await?;

    for kind in [Kind::Incident, Kind::Alert] {
        w.on_call_rule(
            kind,
            "Critical",
            "Right Away",
            Severity::Critical,
            &[payments],
        )
        .await?;
        let record = w.open(kind, Severity::Critical, &[]).await?;
        wrote_a_run_without_place(&w, "an on-call rule").await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.levels_paged().await?;
        let on_level: Option<i32> = sqlx::query_scalar(
            r#"SELECT "lastExecutedEscalationRuleOrder" FROM "OnCallDutyPolicyExecutionLog"
               ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .fetch_one(&w.pool)
        .await?;
        assert_eq!(on_level, Some(1));

        w.start_policy(kind, record, database, &signed_in(ADA))
            .await?;
        wrote_a_run_without_place(&w, "a person").await?;
        let workflow = InteractionProps {
            workflow_id: Some(Uuid::new_v4().to_string()),
            ..InteractionProps::root()
        };
        w.start_policy(kind, record, search, &workflow).await?;
        wrote_a_run_without_place(&w, "a workflow").await?;
        page_cat(&w, kind, record).await?;
        wrote_a_run_without_place(&w, "a page to a person by name").await?;

        w.move_to(kind, record, State::Acknowledged, &signed_in(ADA))
            .await?;
        w.settle().await;
        let report = w.page_again_job(11).await?;
        assert_eq!(report.paged_again, 1, "{report:?}");
        wrote_a_run_without_place(&w, "a page again").await?;
        w.move_to(kind, record, State::Resolved, &InteractionProps::root())
            .await?;

        w.open(kind, Severity::Low, &[database]).await?;
        wrote_a_run_without_place(&w, "a record that names its policies").await?;
    }

    let severity = Kind::Incident.severity(Severity::Critical);
    for (path, asks) in [
        (
            "page-person",
            json!({ "recordKind": "Incident", "severityId": severity }),
        ),
        (
            "page-policy",
            json!({ "policyId": database, "recordKind": "Incident", "severityId": severity }),
        ),
    ] {
        let path = format!("/on-call-test-page/{path}");
        let (status, answer) = w.send(ADA, Method::POST, &path, Some(&asks)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        wrote_a_run_without_place(&w, &path).await?;
    }
    Ok(())
}
