//! A record is measured again when a moment its measurements start or end at changes while its
//! state does not (#18131): the first page about it, and the corrected start of an alert's impact.

use crate::failed_starts_pg::page_directly;
use crate::on_call_world::{
    api_key, signed_in, Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{find_table, InteractionProps};
use serde_json::{json, Map};
use std::time::Duration as StdDuration;
use tokio::time::timeout;
use uuid::Uuid;

/// Opens a record that pages nobody, and waits until it is measured.
async fn open(w: &OnCallWorld, kind: Kind) -> TestResult<Uuid> {
    let record = w.open(kind, Severity::Critical, &[]).await?;
    w.settle().await;
    w.measured.take();
    Ok(record)
}

/// When the record was changed last, and when somebody was first paged about it.
async fn changed_and_paged(
    w: &OnCallWorld,
    kind: Kind,
    record: Uuid,
) -> TestResult<(DateTime<Utc>, Option<DateTime<Utc>>)> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "updatedAt", "firstPagedAt" FROM "{}" WHERE "_id" = $1"#,
        kind.table()
    )))
    .bind(record)
    .fetch_one(&w.pool)
    .await?)
}

/// A policy's first page about a record has it measured again, once. Nobody changed the record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_page_about_a_record_has_it_measured_again_and_no_later_one_does() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    for kind in Kind::ALL {
        let record = open(&w, kind).await?;
        let (changed_at, first_paged_at) = changed_and_paged(&w, kind, record).await?;
        assert_eq!(first_paged_at, None, "{kind:?}");

        w.start_policy(kind, record, policy, &InteractionProps::root())
            .await?;
        w.wait_for_people(kind, record, 1).await?;
        w.settle().await;
        let paged = changed_and_paged(&w, kind, record).await?;
        assert_eq!(paged.0, changed_at, "{kind:?}");
        assert!(paged.1.is_some(), "{kind:?}");
        // An episode has no measurements.
        let is_measured = matches!(kind, Kind::Incident | Kind::Alert);
        let measured = w.measured.take();
        assert_eq!(measured, Vec::from_iter(is_measured.then_some(record)));

        w.run_job(6).await?;
        w.settle().await;
        let people = w.people_notified(kind, record).await?;
        assert_eq!(people, ["Ada", "Bob"], "{kind:?}");
        assert_eq!(changed_and_paged(&w, kind, record).await?, paged);
        assert!(w.measured.take().is_empty(), "{kind:?}");
    }
    Ok(())
}

/// Somebody paged directly is paged all the same, and at once, however long the measuring takes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_page_does_not_wait_until_its_record_is_measured() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for kind in [Kind::Incident, Kind::Alert] {
        let record = open(&w, kind).await?;
        let (changed_at, _) = changed_and_paged(&w, kind, record).await?;
        let held = w.measured.held.lock().await;
        let paged = page_directly(&w, kind, record, ADA);
        timeout(StdDuration::from_secs(20), paged).await??;
        let people = w.wait_for_people(kind, record, 1).await?;
        assert_eq!(people, ["Ada"], "{kind:?}");
        assert!(w.measured.take().is_empty(), "{kind:?}");
        drop(held);
        w.settle().await;
        assert_eq!(w.measured.take(), vec![record], "{kind:?}");

        page_directly(&w, kind, record, BOB).await?;
        w.settle().await;
        let people = w.people_notified(kind, record).await?;
        assert_eq!(people, ["Ada", "Bob"], "{kind:?}");
        assert!(w.measured.take().is_empty(), "{kind:?}");
        let (changed, first_paged_at) = changed_and_paged(&w, kind, record).await?;
        assert_eq!(changed, changed_at, "{kind:?}");
        assert!(first_paged_at.is_some(), "{kind:?}");
    }
    Ok(())
}

/// Whoever corrects when an alert's impact started, and also once it is resolved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_alert_is_measured_again_when_the_start_of_its_impact_is_corrected() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let alerts = find_table("Alert").ok_or("no such table")?;
    let alert = open(&w, Kind::Alert).await?;
    for state in [State::Created, State::Resolved] {
        if state == State::Resolved {
            w.move_to(Kind::Alert, alert, state, &signed_in(ADA))
                .await?;
            w.settle().await;
            w.measured.take();
        }
        for (minutes, who) in [
            (5, signed_in(ADA)),
            (10, api_key()),
            (15, InteractionProps::root()),
        ] {
            let started = Utc::now() - Duration::minutes(minutes);
            let change = Map::from_iter([("impactStartedAt".to_string(), json!(started))]);
            w.service
                .update_one_by_id(alerts, alert, change, None, &who)
                .await?;
            let measured = w.measured.take();
            assert_eq!(measured, vec![alert], "{state:?}, {:?}", who.user_type);
        }
    }
    Ok(())
}
