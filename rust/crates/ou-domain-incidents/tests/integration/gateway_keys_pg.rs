//! A key pressed on a page's call through the SIP voice gateway, which the gateway reports once
//! the call is over (#17649): from that report to what becomes of the record, and to whom the
//! policy pages next.

use crate::on_call_world::{
    Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB, CAT, PROJECT, TEAM,
};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState};
use ou_domain_incidents::call_keypad::DomainKeypadAnswers;
use ou_domain_incidents::pg::PgIncidentsStore;
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, NotificationDispatcher, SystemClock,
    UnconfiguredAiDraftProvider, UnconfiguredTranscriptProvider,
};
use ou_notifications::on_call_answers::OnCallKeypadAnswersRelay;
use ou_notifications::router::{notification_router, NotificationRouterState};
use serde_json::json;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

/// The token in the address the gateway reports the call to.
const TOKEN: &str = "token-of-the-call";

/// Whoever is in the project's team may do everything in the project.
async fn let_everybody_resolve(w: &OnCallWorld) -> TestResult {
    let grant = json!({ "projectId": PROJECT, "teamId": TEAM, "permission": "ProjectOwner" });
    w.create_row("TeamPermission", grant).await?;
    Ok(())
}

/// The incidents domain as the server builds it, which answers the keys.
fn domain(w: &OnCallWorld) -> DomainKeypadAnswers {
    let secret = "gateway-keys-test";
    let members = InMemoryAuthResolver::new(secret);
    members.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let state = IncidentsDomainState::new(
        Arc::new(members),
        Arc::new(PgIncidentsStore::new(w.pool.clone())),
        Arc::clone(&w.store),
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::clone(&w.live) as Arc<dyn NotificationDispatcher>,
        secret,
        Arc::new(SystemClock),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(Arc::clone(&w.service));
    DomainKeypadAnswers::new(state)
}

/// The state the record is in.
async fn state_of(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Option<Uuid>> {
    let state = match kind {
        Kind::Incident | Kind::IncidentEpisode => "currentIncidentStateId",
        Kind::Alert | Kind::AlertEpisode => "currentAlertStateId",
    };
    let table = kind.table();
    let sql = format!(r#"SELECT "{state}" FROM "{table}" WHERE "_id" = $1"#);
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(record)
        .fetch_one(&w.pool)
        .await?)
}

/// Who resolved the record, once for each time it was.
async fn resolved_by(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<Option<Uuid>>> {
    let (table, record_column, state_column) = kind.state_timeline();
    let sql = format!(
        r#"SELECT "createdByUserId" FROM "{table}"
           WHERE "{record_column}" = $1 AND "{state_column}" = $2 AND "deletedAt" IS NULL"#
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(record)
        .bind(kind.state(State::Resolved))
        .fetch_all(&w.pool)
        .await?)
}

/// The record of the call that told `person` of the record.
async fn called(w: &OnCallWorld, kind: Kind, record: Uuid, person: Uuid) -> TestResult<Uuid> {
    let of_record = format!(
        r#"SELECT "_id" FROM "UserOnCallLogTimeline"
           WHERE "{}" = $1 AND "userId" = $2 ORDER BY "createdAt" LIMIT 1"#,
        kind.triggered_by()
    );
    let page: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(of_record))
        .bind(record)
        .bind(person)
        .fetch_one(&w.pool)
        .await?;
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "CallLog" ("version", "projectId", "toNumber", "callData", "status",
               "statusCallbackToken", "userOnCallLogTimelineId")
           VALUES (1, $1, '+15550002221', '{}', 'Calling', $2, $3) RETURNING "_id""#,
    )
    .bind(PROJECT)
    .bind(TOKEN)
    .bind(page)
    .fetch_one(&w.pool)
    .await?)
}

/// The gateway reports, as often as `times`, that `key` was pressed on `call`.
async fn reported(w: &OnCallWorld, call: Uuid, key: &str, times: usize) -> TestResult {
    let keypad_answers = OnCallKeypadAnswersRelay::default();
    keypad_answers.fill(Arc::new(domain(w)));
    let state = NotificationRouterState {
        keypad_answers,
        ..NotificationRouterState::default()
    };
    let app = notification_router(Arc::new(state.with_pg_stores(
        w.pool.clone(),
        Arc::clone(&w.service),
        None,
    )));
    let report = json!({
        "callId": call, "status": "answered", "sipStatusCode": 200, "dtmfDigit": key,
        "statusMessage": format!("Call answered; callee pressed DTMF {key}."),
        "durationSeconds": 9,
    });
    for _ in 0..times {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!(
                "/api/notification/call/sip-status-callback/{call}/{TOKEN}"
            ))
            .header("content-type", "application/json")
            .body(Body::from(report.to_string()))?;
        let answer = app.clone().oneshot(request).await?;
        assert_eq!(answer.status(), StatusCode::OK);
        w.settle().await;
    }
    Ok(())
}

/// Ada is paged about a new record of `kind`, and called.
async fn ada_is_called(w: &OnCallWorld, kind: Kind, policy: Uuid) -> TestResult<(Uuid, Uuid)> {
    let record = w.open(kind, Severity::Critical, &[policy]).await?;
    w.wait_for_people(kind, record, 1).await?;
    w.settle().await;
    Ok((record, called(w, kind, record, ADA).await?))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_three_resolves_what_the_call_is_about_and_pages_nobody_else() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let_everybody_resolve(&w).await?;
    let policy = w.policy("Checkout", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    for kind in Kind::ALL {
        let (record, call) = ada_is_called(&w, kind, policy).await?;

        // The gateway sends a report again whose answer it did not get.
        reported(&w, call, "3", 2).await?;
        w.run_job(6).await?;

        let is = state_of(&w, kind, record).await?;
        assert_eq!(is, Some(kind.state(State::Resolved)), "{kind:?}");
        let by = resolved_by(&w, kind, record).await?;
        assert_eq!(by, [Some(ADA)], "{kind:?}");
        let people = w.people_notified(kind, record).await?;
        assert_eq!(people, ["Ada"], "{kind:?}");
    }
    Ok(())
}

/// Ada may resolve nothing in the project: her 3 is no answer, and Bob is called when her time
/// is over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_three_of_somebody_who_may_not_resolve_changes_nothing() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Checkout", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    let kind = Kind::Incident;
    let (record, call) = ada_is_called(&w, kind, policy).await?;
    let before = state_of(&w, kind, record).await?;

    reported(&w, call, "3", 1).await?;

    assert_eq!(state_of(&w, kind, record).await?, before);
    assert_eq!(w.people_notified(kind, record).await?, ["Ada"]);
    let says: String =
        sqlx::query_scalar(r#"SELECT "statusMessage" FROM "CallLog" WHERE "_id" = $1"#)
            .bind(call)
            .fetch_one(&w.pool)
            .await?;
    assert!(says.contains(" Not resolved: "), "{says}");

    w.run_job(6).await?;
    assert_eq!(w.people_notified(kind, record).await?, ["Ada", "Bob"]);
    Ok(())
}

/// Ada is on the first two levels. Her one 2 moves the policy on by one of them, however often
/// it is reported.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_two_that_is_reported_twice_escalates_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let levels: [(&[Uuid], i64); 3] = [(&[ADA], 5), (&[ADA, BOB], 5), (&[CAT], 5)];
    let policy = w.policy("Checkout", &levels).await?;
    for kind in Kind::ALL {
        let (record, call) = ada_is_called(&w, kind, policy).await?;

        reported(&w, call, "2", 2).await?;

        // Her call says that she escalated it: only Bob's is still open.
        let people = w.people_notified(kind, record).await?;
        assert_eq!(people, ["Bob"], "{kind:?}");
    }
    Ok(())
}
