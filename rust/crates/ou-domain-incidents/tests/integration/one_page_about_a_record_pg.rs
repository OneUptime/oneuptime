//! Somebody whom two pages reach about one record is sent one of them (#17031): the other is left
//! to it for as long as it stands, and takes over from it when it is over without an answer.

use crate::on_call_world::{
    run_sql, signed_in, without_links, Kind, OnCallWorld, Severity, TestResult, BOB, CAT, DAN,
    PROJECT,
};
use axum::http::{Method, StatusCode};
use ou_db_pg::InteractionProps;
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageRequest, DirectPageTargets, DirectPageWorkflow,
};
use serde_json::json;
use std::time::Duration;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

/// What a page of Bob's says that is left to the one First sent him.
const LEFT_TO_FIRST: &str = "Already paged about this by First, so not paged again.";
const FIRST_IS_OVER: &str = "Their page from First is over, so this policy pages them now.";

/// How a policy's page of Bob stands, and what it says.
type Stands = (String, String);

fn stands(status: &str, message: &str) -> Stands {
    (status.to_string(), message.to_string())
}

/// Bob's latest page from `policy` about the record.
async fn page_from(w: &OnCallWorld, kind: Kind, record: Uuid, policy: Uuid) -> TestResult<Stands> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "status", COALESCE("statusMessage", '') FROM "UserOnCallLog"
           WHERE "{}" = $1 AND "onCallDutyPolicyId" = $2 AND "userId" = $3
           ORDER BY "createdAt" DESC LIMIT 1"#,
        kind.triggered_by()
    )))
    .bind(record)
    .bind(policy)
    .bind(BOB)
    .fetch_one(&w.pool)
    .await?)
}

/// What the run of the policy `name` last said of Bob.
async fn line_of(w: &OnCallWorld, kind: Kind, record: Uuid, name: &str) -> TestResult<Stands> {
    let line = w
        .lines(kind, record)
        .await?
        .into_iter()
        .rfind(|line| line.policy.as_deref() == Some(name) && line.person.as_deref() == Some("Bob"))
        .ok_or_else(|| format!("{name} says nothing of Bob"))?;
    Ok((line.status, line.message))
}

/// Waits until the policies under way paged whom they name, and their notifications went out.
async fn paged(w: &OnCallWorld) -> TestResult {
    w.levels_paged().await?;
    w.settle().await;
    Ok(())
}

/// Opens a record that First pages Bob about, and that `policy`, which a workflow starts then,
/// names him for too.
async fn open_and_start(
    w: &OnCallWorld,
    kind: Kind,
    first: Uuid,
    policy: Uuid,
) -> TestResult<Uuid> {
    let record = w.open(kind, Severity::Critical, &[first]).await?;
    paged(w).await?;
    w.start_policy(kind, record, policy, &InteractionProps::root())
        .await?;
    paged(w).await?;
    Ok(record)
}

/// A later level of another policy leaves somebody to the page they have, though all of that
/// page's notifications went out: its run and the record's feed say so, and it goes on after
/// its wait.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_is_paged_already_is_left_to_that_page() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let first = w.policy("First", &[(&[BOB], 30)]).await?;
    let second = w
        .policy("Second", &[(&[CAT], 1), (&[BOB], 5), (&[DAN], 5)])
        .await?;
    for kind in Kind::ALL {
        let noun = kind.slug();
        let record = w.open(kind, Severity::Critical, &[first, second]).await?;
        paged(&w).await?;
        w.run_job(2).await?;
        let mut people = w.people_notified(kind, record).await?;
        people.sort();
        assert_eq!(people, ["Bob", "Cat"], "{noun}");
        assert_eq!(page_from(&w, kind, record, first).await?.0, "Completed");
        let left = stands("Already Paged", LEFT_TO_FIRST);
        assert_eq!(page_from(&w, kind, record, second).await?, left, "{noun}");
        assert_eq!(line_of(&w, kind, record, "Second").await?, left, "{noun}");
        let feed = w.feed(kind, record).await?;
        let said = "On-call policy **Second** did not page **Bob Kahn** again at **Level 2 of 3**: on-call policy **First** is paging them about this already.";
        assert!(
            feed.iter().any(|entry| without_links(entry).contains(said)),
            "{noun}: {feed:#?}"
        );

        // It waits for Bob as it would have, and the job of people's pages sends him nothing.
        w.person_page_job(6).await?;
        w.run_job(6).await?;
        assert_eq!(w.people_notified(kind, record).await?.len(), 2, "{noun}");
        w.run_job(8).await?;
        let mut people = w.people_notified(kind, record).await?;
        people.sort();
        assert_eq!(people, ["Bob", "Cat", "Dan"], "{noun}");
    }
    Ok(())
}

/// Three policies start in the same moment, and all name Bob. The first to come to him pages him,
/// and the others leave him to that page: they look for one only once it is written, which the
/// test holds up for as long as it takes all three to get that far.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn policies_that_start_in_the_same_moment_page_somebody_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let mut policies = Vec::new();
    for name in ["First", "Second", "Third"] {
        policies.push(w.policy(name, &[(&[BOB], 30)]).await?);
    }
    for kind in Kind::ALL {
        let mut nobody_writes = w.pool.begin().await?;
        sqlx::query(r#"LOCK TABLE "UserOnCallLog" IN SHARE MODE"#)
            .execute(&mut *nobody_writes)
            .await?;
        let record = w.open(kind, Severity::Critical, &policies).await?;
        timeout(Duration::from_secs(20), async {
            let waits = r#"SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                           WHERE datname = current_database() AND wait_event_type = 'Lock'
                             AND query LIKE '%"UserOnCallLog"%')"#;
            while !sqlx::query_scalar::<_, bool>(waits)
                .fetch_one(&w.pool)
                .await?
            {
                sleep(Duration::from_millis(10)).await;
            }
            TestResult::Ok(())
        })
        .await??;
        sleep(Duration::from_millis(300)).await;
        nobody_writes.rollback().await?;

        paged(&w).await?;
        let mut pages = Vec::new();
        for policy in &policies {
            pages.push(page_from(&w, kind, record, *policy).await?.0);
        }
        pages.sort();
        assert_eq!(
            pages,
            ["Already Paged", "Already Paged", "Completed"],
            "{kind:?}"
        );
        assert_eq!(w.people_notified(kind, record).await?, ["Bob"], "{kind:?}");
    }
    Ok(())
}

/// A policy leaves whoever a workflow's step or a person paged directly to that page, and its
/// line names them. A direct page that names nobody stands for nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_policy_leaves_whoever_was_paged_directly_to_that_page() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("First", &[(&[BOB], 5)]).await?;
    let workflow = Uuid::new_v4();
    let sent_by = [
        (
            format!(
                r#""triggeredByWorkflowId" = '{workflow}', "triggeredByWorkflowName" = 'Nightly Checks', "triggeredByUserId" = '{CAT}'"#
            ),
            Some("Already paged about this through the workflow Nightly Checks, so not paged again."),
        ),
        (
            format!(
                r#""triggeredByWorkflowId" = NULL, "triggeredByWorkflowName" = NULL, "triggeredByUserId" = '{CAT}'"#
            ),
            Some("Already paged directly about this by Cat Stevens, so not paged again."),
        ),
        (
            r#""triggeredByWorkflowId" = NULL, "triggeredByWorkflowName" = NULL, "triggeredByUserId" = NULL"#
                .to_string(),
            None,
        ),
    ];
    for kind in [Kind::Incident, Kind::Alert] {
        for (sent_by, left_to) in &sent_by {
            let record = w.open(kind, Severity::Critical, &[]).await?;
            let id = record.to_string();
            let page = w
                .engine()
                .start_direct_page(DirectPageRequest {
                    project_id: PROJECT.to_string(),
                    about: if kind == Kind::Incident {
                        DirectPageAbout::Incident { id }
                    } else {
                        DirectPageAbout::Alert { id }
                    },
                    title: "Checkout down".to_string(),
                    targets: DirectPageTargets {
                        user_ids: vec![BOB.to_string()],
                        ..DirectPageTargets::default()
                    },
                    asked: DirectPageAsk::default(),
                    workflow: Some(DirectPageWorkflow {
                        id: workflow.to_string(),
                        name: "Nightly Checks".to_string(),
                    }),
                    is_observer_page: false,
                })
                .await?;
            run_sql(
                &w.pool,
                format!(
                    r#"UPDATE "OnCallDutyPolicyExecutionLog" SET {sent_by} WHERE "_id" = '{}'"#,
                    page.execution_log_id
                ),
            )
            .await?;
            w.start_policy(kind, record, policy, &InteractionProps::root())
                .await?;
            paged(&w).await?;
            let said = line_of(&w, kind, record, "First").await?;
            let people = w.people_notified(kind, record).await?;
            match left_to {
                Some(line) => {
                    assert_eq!(said, stands("Already Paged", line), "{kind:?}");
                    assert_eq!(people, ["Bob"], "{kind:?}: {line}");
                }
                None => {
                    assert_eq!(said.0, "Notification Sent", "{kind:?}: {said:?}");
                    assert_eq!(people, ["Bob", "Bob"], "{kind:?}");
                }
            }
        }
    }
    Ok(())
}

/// A page its person answered, escalated or never got, or whose run is over or waits for its
/// hours, stands for no other: a policy that starts then pages them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_is_over_stands_for_no_other() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let first = w.policy("First", &[(&[BOB], 30)]).await?;
    let second = w.policy("Second", &[(&[BOB], 30)]).await?;
    for (table, over) in [
        ("UserOnCallLog", r#""acknowledgedAt" = now()"#),
        ("UserOnCallLog", r#""status" = 'Passed On'"#),
        ("UserOnCallLog", r#""status" = 'Error'"#),
        (
            "OnCallDutyPolicyExecutionLog",
            r#""status" = 'Execution Completed'"#,
        ),
        ("OnCallDutyPolicyExecutionLog", r#""status" = 'Waiting'"#),
        ("OnCallDutyPolicyExecutionLog", r#""deletedAt" = now()"#),
    ] {
        let alert = w.open(Kind::Alert, Severity::Critical, &[first]).await?;
        paged(&w).await?;
        run_sql(
            &w.pool,
            format!(r#"UPDATE "{table}" SET {over} WHERE "triggeredByAlertId" = '{alert}'"#),
        )
        .await?;
        w.start_policy(Kind::Alert, alert, second, &InteractionProps::root())
            .await?;
        paged(&w).await?;
        let from_second = w
            .notified(Kind::Alert, alert)
            .await?
            .into_iter()
            .filter(|sent| sent.policy == "Second")
            .map(|sent| sent.person)
            .collect::<Vec<_>>();
        assert_eq!(from_second, ["Bob"], "{over}");
    }
    Ok(())
}

/// An observer's page and a responder's are never one, a test page stands for none, and a policy
/// that a person starts pages whom it names, whoever pages them already.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observers_tests_and_what_a_person_starts_are_paged_apart() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let first = w.policy("First", &[(&[BOB], 30)]).await?;
    let second = w.policy("Second", &[(&[BOB], 30)]).await?;
    let observers = w.policy("Observers", &[(&[BOB], 30)]).await?;
    let rule = w
        .on_call_rule(
            Kind::Incident,
            "Keep informed",
            "Right Away",
            Severity::Critical,
            &[observers],
        )
        .await?;
    run_sql(
        &w.pool,
        format!(r#"UPDATE "IncidentOnCallRule" SET "pageAs" = 'Observers' WHERE "_id" = '{rule}'"#),
    )
    .await?;
    let (status, sent) = w
        .send(
            CAT,
            Method::POST,
            "/on-call-test-page/page-person",
            Some(&json!({
                "userId": BOB,
                "recordKind": "Incident",
                "severityId": Kind::Incident.severity(Severity::Critical),
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let incident = w.open(Kind::Incident, Severity::Critical, &[first]).await?;
    paged(&w).await?;
    let told = w.people_notified(Kind::Incident, incident).await?;
    assert_eq!(told, ["Bob", "Bob"], "as a responder and as an observer");

    w.start_policy(Kind::Incident, incident, second, &signed_in(DAN))
        .await?;
    paged(&w).await?;
    let told = w.people_notified(Kind::Incident, incident).await?;
    assert_eq!(told.len(), 3, "a person started Second: {told:?}");

    // One that a workflow starts leaves Bob to his page as a responder, never to the observer's.
    w.start_policy(Kind::Incident, incident, second, &InteractionProps::root())
        .await?;
    paged(&w).await?;
    assert_eq!(
        page_from(&w, Kind::Incident, incident, second).await?,
        stands("Already Paged", LEFT_TO_FIRST)
    );
    let told = w.people_notified(Kind::Incident, incident).await?;
    assert_eq!(told.len(), 3, "{told:?}");
    Ok(())
}

/// The policy that paged Bob is deleted while another's page of him is left to it: that one goes
/// on where the first stopped, and sends what is left of his rules.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_goes_on_where_the_one_it_was_left_to_stopped() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    // He is emailed as a page starts, and once more ten minutes later.
    w.notify(BOB, 10).await?;
    let second = w.policy("Second", &[(&[BOB], 30)]).await?;
    for kind in Kind::ALL {
        let noun = kind.slug();
        let first = w.policy("First", &[(&[BOB], 30)]).await?;
        let record = open_and_start(&w, kind, first, second).await?;
        w.delete("OnCallDutyPolicy", first).await?;
        w.person_page_job(1).await?;
        let takes_over = stands("Executing", FIRST_IS_OVER);
        assert_eq!(
            page_from(&w, kind, record, second).await?,
            takes_over,
            "{noun}"
        );
        assert_eq!(
            line_of(&w, kind, record, "Second").await?,
            takes_over,
            "{noun}"
        );
        // What First sent is deleted with it, and is not sent again.
        let told = w.people_notified(kind, record).await?;
        assert!(told.is_empty(), "{noun}: {told:?}");

        for minutes in [11, 12] {
            w.person_page_job(minutes).await?;
            let told = w.people_notified(kind, record).await?;
            assert_eq!(told, ["Bob"], "{noun}");
        }
    }
    Ok(())
}

/// What is left to a page that is over is sent when that page never went out, or is gone; when
/// all of it went out nothing is, and the policy's line goes on saying who paged Bob.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_sends_what_the_one_it_was_left_to_did_not() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let first = w.policy("First", &[(&[BOB], 30)]).await?;
    let second = w.policy("Second", &[(&[BOB], 30)]).await?;
    let of_first = format!(r#""onCallDutyPolicyId" = '{first}'"#);
    for (over, is_sent_again) in [
        (
            format!(
                r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "status" = 'Execution Completed' WHERE {of_first}"#
            ),
            false,
        ),
        (
            format!(r#"UPDATE "UserOnCallLog" SET "status" = 'Passed On' WHERE {of_first}"#),
            false,
        ),
        (
            format!(r#"UPDATE "UserOnCallLog" SET "status" = 'Error' WHERE {of_first}"#),
            true,
        ),
        (
            format!(r#"DELETE FROM "UserOnCallLog" WHERE {of_first}"#),
            true,
        ),
    ] {
        let incident = open_and_start(&w, Kind::Incident, first, second).await?;
        run_sql(&w.pool, over.clone()).await?;
        for minutes in [1, 2] {
            w.person_page_job(minutes).await?;
            let page = page_from(&w, Kind::Incident, incident, second).await?;
            assert_eq!(page.0, "Completed", "{over}");
            let from_second = w
                .notified(Kind::Incident, incident)
                .await?
                .into_iter()
                .filter(|sent| sent.policy == "Second")
                .count();
            assert_eq!(from_second, usize::from(is_sent_again), "{over}");
            let line = line_of(&w, Kind::Incident, incident, "Second").await?;
            if is_sent_again {
                assert_eq!(line.0, "Notification Sent", "{over}");
            } else {
                assert_eq!(page.1, LEFT_TO_FIRST, "{over}");
                assert_eq!(line, stands("Already Paged", LEFT_TO_FIRST), "{over}");
            }
        }
    }
    Ok(())
}

/// Bob answered his page, and the server stopped before it wrote that to the one left to it: the
/// job that looks after the pages answers that one too, and its run says that he did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_to_a_page_answers_the_one_left_to_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let first = w.policy("First", &[(&[BOB], 30)]).await?;
    let second = w.policy("Second", &[(&[BOB], 30)]).await?;
    for (kind, named) in [
        (Kind::Incident, "Incident"),
        (Kind::Alert, "Alert"),
        (Kind::IncidentEpisode, "Incident Episode"),
        (Kind::AlertEpisode, "Alert Episode"),
    ] {
        let record = open_and_start(&w, kind, first, second).await?;
        assert_eq!(
            page_from(&w, kind, record, second).await?,
            stands("Already Paged", LEFT_TO_FIRST),
            "{kind:?}"
        );
        run_sql(
            &w.pool,
            format!(
                r#"UPDATE "UserOnCallLog"
                   SET "status" = 'Completed', "acknowledgedAt" = now(),
                       "acknowledgedByUserId" = "userId"
                   WHERE "{}" = '{record}' AND "onCallDutyPolicyId" = '{first}'"#,
                kind.triggered_by()
            ),
        )
        .await?;
        w.person_page_job(1).await?;

        let bob_did = format!("{named} acknowledged by Bob Kahn (bob@example.com)");
        assert_eq!(
            page_from(&w, kind, record, second).await?,
            stands("Completed", &bob_did),
            "{kind:?}"
        );
        assert_eq!(
            line_of(&w, kind, record, "Second").await?,
            stands("Successfully Acknowledged", &bob_did),
            "{kind:?}"
        );
        let runs = w.runs(kind, record).await?;
        let run = runs.iter().find(|run| run.policy == "Second");
        assert_eq!(
            run.map(|run| (run.status.as_str(), run.message.as_str())),
            Some(("Execution Completed", bob_did.as_str())),
            "{kind:?}"
        );
    }
    Ok(())
}

/// Bob cannot take his page: another left to it is not sent to him at once, whether he
/// escalates that one with it or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_escalates_a_page_is_not_sent_the_one_left_to_it() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let first = w.policy("First", &[(&[BOB], 30)]).await?;
    let second = w.policy("Second", &[(&[BOB], 30)]).await?;
    for (kind, escalates_both) in [(Kind::Incident, true), (Kind::Alert, false)] {
        let record = open_and_start(&w, kind, first, second).await?;
        if escalates_both {
            let path = format!("/on-call-page/pass-on/{}/{record}", kind.slug());
            let (status, answer) = w.send(BOB, Method::POST, &path, None).await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
        } else {
            let run = w
                .runs(kind, record)
                .await?
                .into_iter()
                .find(|run| run.policy == "First")
                .ok_or("First did not run")?;
            w.engine()
                .pass_on_execution(&run.id.to_string(), &BOB.to_string(), None)
                .await?;
        }
        w.settle().await;
        w.person_page_job(1).await?;
        // The message he got says that he escalated it, and there is no other.
        let told = w.people_notified(kind, record).await?;
        assert!(told.is_empty(), "{kind:?}: {told:?}");
        let page = page_from(&w, kind, record, second).await?;
        let expected = if escalates_both {
            "Passed On"
        } else {
            "Completed"
        };
        assert_eq!(page.0, expected, "{kind:?}: {page:?}");
    }
    Ok(())
}
