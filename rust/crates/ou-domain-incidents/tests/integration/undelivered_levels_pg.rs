//! A level that nobody is left on whom a page can reach (#18029): every message was refused as it
//! was sent, or its provider does not answer. The policy goes on to the next level at once, and
//! waits for whoever may still hear of it.

use crate::escalated_meanwhile_pg::{about, before, hold_up, NEW_LINE, WAITS};
use crate::failed_starts_pg::run_sql;
use crate::on_call_world::{Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN};
use crate::two_at_once_pg::{on_level, stands, wait_until};
use ou_domain_incidents::escalation::PassOnOutcomeKind;
use ou_notifications::email::EmailError;
use uuid::Uuid;

const NOT_DELIVERED: &str = "No page at this level was delivered, so the policy moved on at once.";

/// The mail server knows nobody at this address.
fn refuses() -> EmailError {
    EmailError::Smtp {
        response_code: Some(550),
        response: "550 5.1.1 No such user".to_string(),
        message: "550 5.1.1 No such user".to_string(),
        refused_inline_images: false,
    }
}

/// The mail server is away.
fn away() -> EmailError {
    EmailError::Transport("The mail server did not answer.".to_string())
}

/// The levels of which the record's run says that none of their pages was delivered.
async fn passed_at_once(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
    let lines = w.lines(kind, record).await?;
    let passed = lines
        .into_iter()
        .filter(|line| line.message == NOT_DELIVERED);
    Ok(passed.filter_map(|line| line.level).collect())
}

/// Nobody hears of it on the first level: the second is paged right then, once, and the first
/// says why nobody was waited for. The jobs of the next minutes leave it at that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_none_of_whose_messages_goes_out_is_passed_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Payments", &[(&[ADA, BOB], 30), (&[CAT], 30), (&[DAN], 30)])
        .await?;
    let refusals: [fn() -> EmailError; 4] = [refuses, away, away, refuses];
    for (kind, refusal) in Kind::ALL.into_iter().zip(refusals) {
        w.mail.refuse_to("ada", Some(refusal));
        w.mail.refuse_to("bob", Some(refuses));
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Cat"]);
        for _ in 0..2 {
            w.settle().await;
            assert_eq!(stands(&w, kind, record).await?, on_level(2), "{kind:?}");
            assert_eq!(passed_at_once(&w, kind, record).await?, ["Level 1"]);
            assert_eq!(w.people_notified(kind, record).await?, ["Cat"], "{kind:?}");
            w.run_job(1).await?;
        }
        let feed = w.feed(kind, record).await?;
        let says_why = |entry: &&String| entry.contains("no page was delivered");
        assert_eq!(feed.iter().filter(says_why).count(), 1, "{feed:?}");
    }
    Ok(())
}

/// The mail server is away as Ada is paged. Bob, on the next level, is paged at once, and Ada
/// hears of it too once the server is back.
#[tokio::test]
async fn whoever_could_not_be_reached_hears_of_it_later() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Payments", &[(&[ADA], 30), (&[BOB], 30), (&[CAT], 30)])
        .await?;
    let kind = Kind::Incident;
    w.mail.refuse_to("ada", Some(away));
    let incident = w.open(kind, Severity::Critical, &[policy]).await?;
    assert_eq!(w.wait_for_people(kind, incident, 1).await?, ["Bob"]);
    w.settle().await;

    w.mail.refuse_to("ada", None);
    run_sql(
        &w,
        r#"UPDATE "UserOnCallLogTimeline"
           SET "createdAt" = "createdAt" - interval '1 minute',
               "updatedAt" = "updatedAt" - interval '1 minute'"#,
    )
    .await?;
    w.person_page_job(0).await?;
    assert_eq!(w.people_notified(kind, incident).await?, ["Ada", "Bob"]);
    assert_eq!(stands(&w, kind, incident).await?, on_level(2));
    Ok(())
}

/// The server that sent the message stopped before it looked at the level. The job of the next
/// minute does, and only that once.
#[tokio::test]
async fn the_job_passes_a_level_that_nobody_looked_at() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Payments", &[(&[ADA], 30), (&[BOB], 30), (&[CAT], 30)])
        .await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        run_sql(
            &w,
            &format!(
                r#"UPDATE "UserOnCallLogTimeline"
                   SET "status" = 'Error', "statusMessage" = '550 5.1.1 No such user'
                   WHERE "userId" = '{ADA}'"#
            ),
        )
        .await?;
        for _ in 0..2 {
            w.run_job(0).await?;
            w.settle().await;
            assert_eq!(w.people_notified(kind, record).await?, ["Bob"], "{kind:?}");
            assert_eq!(stands(&w, kind, record).await?, on_level(2), "{kind:?}");
            assert_eq!(passed_at_once(&w, kind, record).await?, ["Level 1"]);
        }
    }
    Ok(())
}

/// Ada's email is refused while her level has still to page Bob, whom nothing reaches either. The
/// next level is paged as soon as that is known.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_refused_while_its_level_is_still_being_paged_counts_too() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    before(&w, NEW_LINE, &about(BOB), WAITS).await?;
    run_sql(
        &w,
        &format!(r#"UPDATE "UserEmail" SET "isVerified" = false WHERE "userId" = '{BOB}'"#),
    )
    .await?;
    w.mail.refuse_to("ada", Some(refuses));
    let policy = w
        .policy("Payments", &[(&[ADA, BOB], 30), (&[CAT], 30), (&[DAN], 30)])
        .await?;
    for kind in [Kind::Incident, Kind::Alert] {
        let held_up = hold_up(&w).await?;
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        wait_until("Ada's email is refused", async || {
            let refused: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT EXISTS (SELECT 1 FROM "UserOnCallLogTimeline"
                   WHERE "userId" = '{ADA}' AND "status" = 'Error' AND "{}" = '{record}')"#,
                kind.triggered_by()
            )))
            .fetch_one(&w.pool)
            .await?;
            Ok(refused)
        })
        .await?;
        assert!(w.people_notified(kind, record).await?.is_empty());

        held_up.commit().await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Cat"]);
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?, ["Cat"], "{kind:?}");
        assert_eq!(stands(&w, kind, record).await?, on_level(2), "{kind:?}");
        assert_eq!(passed_at_once(&w, kind, record).await?, ["Level 1"]);
    }
    Ok(())
}

/// Ada's email is refused, and Bob's goes out: he may answer it. The next level comes when the
/// wait of theirs is over.
#[tokio::test]
async fn a_level_waits_while_one_of_its_messages_went_out() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Payments", &[(&[ADA, BOB], 30), (&[CAT], 30), (&[DAN], 30)])
        .await?;
    let kind = Kind::Alert;
    w.mail.refuse_to("ada", Some(refuses));
    let alert = w.open(kind, Severity::Critical, &[policy]).await?;
    assert_eq!(w.wait_for_people(kind, alert, 1).await?, ["Bob"]);
    w.settle().await;
    w.run_job(1).await?;
    assert_eq!(w.people_notified(kind, alert).await?, ["Bob"]);
    assert_eq!(stands(&w, kind, alert).await?, on_level(1));

    w.run_job(31).await?;
    assert_eq!(w.people_notified(kind, alert).await?, ["Bob", "Cat"]);
    assert_eq!(stands(&w, kind, alert).await?, on_level(2));
    assert!(passed_at_once(&w, kind, alert).await?.is_empty());
    Ok(())
}

/// Dan is emailed again ten minutes after his page. While that is to come, his level waits. Once
/// it is refused too, the next level is paged.
#[tokio::test]
async fn a_level_waits_for_the_last_message_of_its_people() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.notify(DAN, 10).await?;
    let policy = w
        .policy("Payments", &[(&[DAN], 30), (&[CAT], 30), (&[BOB], 30)])
        .await?;
    let kind = Kind::Incident;
    w.mail.refuse_to("dan", Some(refuses));
    let incident = w.open(kind, Severity::Critical, &[policy]).await?;
    wait_until("the level is paged", async || {
        Ok(stands(&w, kind, incident).await? == on_level(1))
    })
    .await?;
    w.settle().await;
    w.run_job(1).await?;
    assert!(w.people_notified(kind, incident).await?.is_empty());
    assert_eq!(stands(&w, kind, incident).await?, on_level(1));

    w.person_page_job(10).await?;
    w.run_job(10).await?;
    assert_eq!(w.people_notified(kind, incident).await?, ["Cat"]);
    assert_eq!(stands(&w, kind, incident).await?, on_level(2));
    assert_eq!(passed_at_once(&w, kind, incident).await?, ["Level 1"]);
    Ok(())
}

/// Nobody comes after the last level, so it waits as long as it is set to: a policy ends no
/// sooner because a message was refused.
#[tokio::test]
async fn the_last_level_waits_whatever_became_of_its_messages() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 30)]).await?;
    let kind = Kind::Alert;
    w.mail.refuse_to("ada", Some(refuses));
    let alert = w.open(kind, Severity::Critical, &[policy]).await?;
    wait_until("the level is paged", async || {
        Ok(stands(&w, kind, alert).await? == on_level(1))
    })
    .await?;
    w.settle().await;
    w.run_job(1).await?;
    assert_eq!(stands(&w, kind, alert).await?, on_level(1));
    assert!(passed_at_once(&w, kind, alert).await?.is_empty());

    w.run_job(31).await?;
    let (status, message, _) = stands(&w, kind, alert).await?;
    assert_eq!(status, "Execution Completed", "{message}");
    Ok(())
}

/// Nobody is on the later levels. The policy looks for somebody there once, says so once, and
/// waits as long as the first level is set to.
#[tokio::test]
async fn a_policy_without_a_later_responder_waits_as_it_would_have() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Payments", &[(&[ADA], 30), (&[], 30), (&[], 30)])
        .await?;
    let kind = Kind::Incident;
    w.mail.refuse_to("ada", Some(refuses));
    let incident = w.open(kind, Severity::Critical, &[policy]).await?;
    let waits = [
        "Executing",
        "Nobody at a later level could be paged. Waiting before it goes on.",
    ];
    wait_until("the policy looked at the later levels", async || {
        let (status, message, _) = stands(&w, kind, incident).await?;
        Ok([status, message] == waits)
    })
    .await?;
    w.settle().await;
    let lines = w.lines(kind, incident).await?;
    assert_eq!(passed_at_once(&w, kind, incident).await?, ["Level 1"]);
    for minutes in [0, 1, 25] {
        w.run_job(minutes).await?;
        let (status, message, _) = stands(&w, kind, incident).await?;
        assert_eq!([status, message], waits, "{minutes}");
        assert_eq!(w.lines(kind, incident).await?, lines, "{minutes}");
    }

    w.run_job(31).await?;
    let (status, message, _) = stands(&w, kind, incident).await?;
    assert_eq!(status, "Execution Completed", "{message}");
    Ok(())
}

/// Both messages of the level are refused in the same moment, and whoever sent them looks at the
/// level at the same time: the next one is paged once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_refused_in_the_same_moment_page_the_next_level_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Payments", &[(&[ADA, BOB], 30), (&[CAT], 30), (&[DAN], 30)])
        .await?;
    w.mail.refuse_to("ada", Some(refuses));
    w.mail.refuse_to("bob", Some(refuses));
    for kind in Kind::ALL {
        let answers = w.mail.mail_service.write().await;
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        wait_until("both emails are with the mail service", async || {
            Ok(w.mail.in_hand() == 2)
        })
        .await?;
        drop(answers);
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Cat"]);
        w.settle().await;
        assert_eq!(w.people_notified(kind, record).await?, ["Cat"], "{kind:?}");
        assert_eq!(stands(&w, kind, record).await?, on_level(2), "{kind:?}");
        assert_eq!(passed_at_once(&w, kind, record).await?, ["Level 1"]);
    }
    Ok(())
}

/// Bob's email is refused, and Ada, who has hers, escalates. Nobody who can hear of it is left on
/// their level, and the job of the next minute goes on to the next. The level does not say that
/// none of its pages was delivered: Ada's was.
#[tokio::test]
async fn a_level_is_left_once_whoever_heard_of_it_escalates() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w
        .policy("Payments", &[(&[ADA, BOB], 30), (&[CAT], 30), (&[DAN], 30)])
        .await?;
    w.mail.refuse_to("bob", Some(refuses));
    for kind in [Kind::Incident, Kind::Alert] {
        let record = w.open(kind, Severity::Critical, &[policy]).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"]);
        w.settle().await;
        assert_eq!(stands(&w, kind, record).await?, on_level(1), "{kind:?}");

        let run = w.runs(kind, record).await?.remove(0).id;
        let escalated = w
            .engine()
            .pass_on_execution(&run.to_string(), &ADA.to_string(), None)
            .await?
            .result
            .ok_or("Ada may escalate")?;
        assert_eq!(escalated.outcome, PassOnOutcomeKind::OthersStillPaged);
        for _ in 0..2 {
            w.run_job(0).await?;
            w.settle().await;
            assert_eq!(w.people_notified(kind, record).await?, ["Cat"], "{kind:?}");
            assert_eq!(stands(&w, kind, record).await?, on_level(2), "{kind:?}");
            assert!(passed_at_once(&w, kind, record).await?.is_empty());
        }
    }
    Ok(())
}
