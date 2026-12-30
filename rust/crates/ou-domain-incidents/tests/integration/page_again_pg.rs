//! A policy pages again when a record it paged about was acknowledged and is not resolved some
//! minutes later: whoever acknowledged it first, then the level that was paging as they did
//! (#16918).

use crate::on_call_world::{
    api_key, signed_in, without_links, Kind, Level, OnCallWorld, Severity, State, TestResult, ADA,
    BOB, CAT, DAN,
};
use uuid::Uuid;

/// What a policy's run says that pages for the first time again, after five minutes.
const PAGING_AGAIN: &str =
    "Paging again (1 of 5): still not resolved 5 minutes after it was acknowledged.";

/// What an email calls the kinds of record, and the column of a record's number.
const fn named(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Incident => ("Incident", "incidentNumberWithPrefix"),
        Kind::Alert => ("Alert", "alertNumberWithPrefix"),
        Kind::IncidentEpisode => ("Incident Episode", "episodeNumberWithPrefix"),
        Kind::AlertEpisode => ("Alert Episode", "episodeNumberWithPrefix"),
    }
}

/// A policy that pages Ada, then Bob, and again five minutes after an acknowledgement.
async fn ada_then_bob(w: &OnCallWorld) -> TestResult<Uuid> {
    let policy = w.policy("Payments", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    w.page_again_after(policy, 5).await?;
    Ok(policy)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_acknowledged_the_record_is_paged_again_first() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = ada_then_bob(&w).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        // Cat is on no level of the policy.
        w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
            .await?;
        w.page_again_job(4).await?;
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?, ["Ada"], "{kind:?}");

        let mails_before = w.mail.sent().len();
        w.page_again_job(6).await?;
        assert_eq!(
            w.wait_for_people(kind, record, 3).await?,
            ["Ada", "Cat", "Ada"],
            "{kind:?}"
        );
        w.settle().await;

        let runs = w.runs(kind, record).await?;
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert_eq!(runs[1].message, PAGING_AGAIN, "{kind:?}");
        let feed: Vec<String> = w
            .feed(kind, record)
            .await?
            .iter()
            .map(|entry| without_links(entry))
            .collect();
        assert!(
            feed.iter().any(|entry| entry.contains(
                "is still not resolved 5 minutes after **Cat Stevens** acknowledged it."
            )),
            "{kind:?}: {feed:?}"
        );
        let (label, number_column) = named(kind);
        let number: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{number_column}" FROM "{}" WHERE "_id" = $1"#,
            kind.table()
        )))
        .bind(record)
        .fetch_one(&w.pool)
        .await?;
        let subject =
            format!("ACTION REQUIRED: {label} {number} still not resolved - Checkout down");
        assert_eq!(
            w.mail.sent()[mails_before..],
            [
                ("cat".to_string(), subject.clone()),
                ("ada".to_string(), subject)
            ]
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_acknowledgement_by_an_api_key_pages_the_level_only() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = ada_then_bob(&w).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.move_to(kind, record, State::Acknowledged, &api_key())
            .await?;
        w.page_again_job(6).await?;
        w.settle().await;
        assert_eq!(
            w.people_notified(kind, record).await?,
            ["Ada", "Ada"],
            "{kind:?}"
        );
        let feed: Vec<String> = w
            .feed(kind, record)
            .await?
            .iter()
            .map(|entry| without_links(entry))
            .collect();
        assert!(
            feed.iter().any(|entry| entry
                .contains("is still not resolved 5 minutes after it was acknowledged.")),
            "{kind:?}: {feed:?}"
        );
    }
    Ok(())
}

/// "Investigating" is a state the project added after "Acknowledged".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moving_an_acknowledged_record_on_is_no_new_acknowledgement() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = ada_then_bob(&w).await?;
    for kind in Kind::ALL {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        w.wait_for_people(kind, record, 1).await?;
        w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
            .await?;
        // Dan moves it on four minutes later.
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicyExecutionLog"
               SET "acknowledgementTimeoutStartedAt" = "acknowledgementTimeoutStartedAt" - interval '4 minutes'
               WHERE "acknowledgementTimeoutStartedAt" IS NOT NULL"#,
        )
        .execute(&w.pool)
        .await?;
        w.move_to(kind, record, State::Investigating, &signed_in(DAN))
            .await?;
        w.page_again_job(2).await?;
        w.settle().await;
        assert_eq!(
            w.people_notified(kind, record).await?,
            ["Ada", "Cat", "Ada"],
            "{kind:?}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_acknowledged_is_paged_once_when_the_level_names_them_too() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Payments", &[(&[BOB, DAN, ADA], 5), (&[CAT], 5)])
        .await?;
    w.page_again_after(policy, 5).await?;
    let record = w
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    w.wait_for_people(Kind::Incident, record, 3).await?;
    w.move_to(Kind::Incident, record, State::Acknowledged, &signed_in(ADA))
        .await?;
    w.page_again_job(6).await?;
    w.settle().await;
    let people = w.people_notified(Kind::Incident, record).await?;
    assert_eq!(people[3..], ["Ada", "Bob", "Dan"]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_with_nobody_waits_for_whoever_acknowledged() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let database = w.team("Database", &[ADA]).await?;
    let level = |teams, people| Level {
        teams,
        people,
        minutes: 5,
        ..Level::default()
    };
    let policy = w
        .policy_of("Payments", &[level(&[database], &[]), level(&[], &[BOB])])
        .await?;
    w.page_again_after(policy, 5).await?;
    let record = w
        .open(Kind::Incident, Severity::Critical, &[policy])
        .await?;
    assert_eq!(w.wait_for_people(Kind::Incident, record, 1).await?, ["Ada"]);
    w.move_to(Kind::Incident, record, State::Acknowledged, &signed_in(CAT))
        .await?;
    sqlx::query(r#"UPDATE "TeamMember" SET "deletedAt" = now() WHERE "teamId" = $1"#)
        .bind(database)
        .execute(&w.pool)
        .await?;

    w.page_again_job(6).await?;
    w.settle().await;
    let paged = async || w.people_notified(Kind::Incident, record).await;
    assert_eq!(paged().await?, ["Ada", "Cat"]);
    // Bob is on the next level, whose turn comes when the wait of the first is over.
    w.run_job(8).await?;
    w.settle().await;
    assert_eq!(paged().await?, ["Ada", "Cat"]);
    w.run_job(12).await?;
    w.settle().await;
    assert_eq!(paged().await?, ["Ada", "Cat", "Bob"]);
    Ok(())
}

/// Each policy has one clock, whatever runs it has about the record, and it starts again when
/// the page again is answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_pages_again_once_each_time_the_wait_is_over() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = ada_then_bob(&w).await?;
    let kind = Kind::Incident;
    let record = w.open(kind, Severity::Critical, &[policy]).await?;
    w.wait_for_people(kind, record, 1).await?;
    // Dan starts the policy once more by hand.
    w.create_row_as(
        "OnCallDutyPolicyExecutionLog",
        serde_json::json!({
            "projectId": crate::on_call_world::PROJECT,
            "onCallDutyPolicyId": policy,
            kind.triggered_by(): record,
            "userNotificationEventType": "Incident Created",
        }),
        &signed_in(DAN),
    )
    .await?;
    w.wait_for_people(kind, record, 2).await?;
    w.settle().await;
    w.move_to(kind, record, State::Acknowledged, &signed_in(CAT))
        .await?;
    // The run Dan started goes on until somebody answers it: Ada does.
    let runs = w.runs(kind, record).await?;
    for run in &runs {
        w.engine()
            .acknowledge_execution(&run.id.to_string(), &ADA.to_string())
            .await?;
    }
    assert_eq!(w.people_notified(kind, record).await?, ["Ada", "Ada"]);

    w.page_again_job(6).await?;
    w.settle().await;
    let people = w.people_notified(kind, record).await?;
    assert_eq!(people.len(), 3, "{people:?}");
    let runs = w.runs(kind, record).await?;
    assert_eq!(runs.len(), 3, "{runs:?}");

    // Ada answers it. Nobody is paged again before the wait is over once more.
    w.engine()
        .acknowledge_execution(&runs[2].id.to_string(), &ADA.to_string())
        .await?;
    w.page_again_job(4).await?;
    w.settle().await;
    assert_eq!(w.runs(kind, record).await?.len(), 3);
    w.page_again_job(6).await?;
    w.settle().await;
    let runs = w.runs(kind, record).await?;
    assert_eq!(runs.len(), 4, "{runs:?}");
    assert_eq!(
        runs[3].message,
        "Paging again (2 of 5): still not resolved 5 minutes after it was acknowledged."
    );

    // Nobody answers this one. It ends after its last level, and the policy pages no more: the
    // clocks of its earlier runs do not count.
    for minutes in [12, 18] {
        w.run_job(minutes).await?;
        w.settle().await;
    }
    let ended = w.runs(kind, record).await?;
    assert!(
        ended[3].status.starts_with("Execution Completed"),
        "{ended:?}"
    );
    w.page_again_job(60).await?;
    w.settle().await;
    let runs = w.runs(kind, record).await?;
    assert_eq!(runs.len(), 4, "{runs:?}");
    Ok(())
}
