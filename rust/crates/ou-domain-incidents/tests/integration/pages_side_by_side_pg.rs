//! Pages go out side by side (#17340): a provider that is slow, or never answers, holds up no
//! page of somebody else and no other notification of the same person, and a job whose time ran
//! out goes on where it stopped.

use crate::on_call_world::{
    Kind, OnCallWorld, Severity, TestResult, ADA, BOB, CAT, DAN, PROJECT, TEAM,
};
use chrono::Utc;
use ou_domain_incidents::on_their_way;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::time::sleep;
use uuid::Uuid;

/// Well above what the pages of these tests take on a slow machine, and well below what they would
/// take one after the other: a webhook that does not answer is waited for ten seconds.
const SOON: Duration = Duration::from_secs(60);

/// How many incidents page the same person in a storm.
const STORM: usize = 30;

async fn within<T>(
    limit: Duration,
    what: &str,
    work: impl Future<Output = TestResult<T>>,
) -> TestResult<T> {
    tokio::time::timeout(limit, work)
        .await
        .map_err(|_| format!("{what} took more than {} s", limit.as_secs()))?
}

/// Has a webhook called `after_minutes` after a page of `person`, before their other
/// notifications, which takes the call and never answers it. How often it was called.
async fn webhook_that_never_answers(
    w: &OnCallWorld,
    person: Uuid,
    after_minutes: i32,
) -> TestResult<Arc<AtomicUsize>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/page", listener.local_addr()?);
    let calls = Arc::new(AtomicUsize::new(0));
    let called = Arc::clone(&calls);
    tokio::spawn(async move {
        let mut callers = Vec::new();
        while let Ok(caller) = listener.accept().await {
            called.fetch_add(1, Ordering::SeqCst);
            callers.push(caller);
        }
    });
    let webhook = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserWebhook" ("_id", "version", "projectId", "userId", "name", "webhookUrl")
           VALUES ($1, 1, $2, $3, 'Pager', $4)"#,
    )
    .bind(webhook)
    .bind(PROJECT)
    .bind(person)
    .bind(url)
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
               "incidentSeverityId", "userWebhookId", "notifyAfterMinutes", "isOptOut", "createdAt")
           VALUES (1, $1, $2, 'When incident on-call policy is executed', $3, $4, $5, false, now() - interval '1 day')"#,
    )
    .bind(PROJECT)
    .bind(person)
    .bind(Kind::Incident.severity(Severity::Critical))
    .bind(webhook)
    .bind(after_minutes)
    .execute(&w.pool)
    .await?;
    Ok(calls)
}

/// Waits until the webhook was called for each incident of a storm.
async fn all_called(calls: &AtomicUsize) -> TestResult {
    within(SOON, "the calls of the webhook", async {
        while calls.load(Ordering::SeqCst) < STORM {
            sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    })
    .await?;
    assert_eq!(calls.load(Ordering::SeqCst), STORM);
    Ok(())
}

/// Opens `count` incidents that page `policy`.
async fn open(w: &OnCallWorld, count: usize, policy: Uuid) -> TestResult<Vec<Uuid>> {
    let mut incidents = Vec::new();
    for _ in 0..count {
        incidents.push(
            w.open(Kind::Incident, Severity::Critical, &[policy])
                .await?,
        );
    }
    Ok(incidents)
}

/// Waits until each of `incidents` notified as many people as `expected` names, and checks that
/// it is them.
async fn all_notified(w: &OnCallWorld, incidents: &[Uuid], expected: &[&str]) -> TestResult {
    for incident in incidents {
        let people = w
            .wait_for_people(Kind::Incident, *incident, expected.len())
            .await?;
        assert_eq!(people, expected);
    }
    Ok(())
}

/// Ada's webhook never answers, and she is paged for thirty incidents: Bob is paged for his at
/// once all the same, and so is Ada by email.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_webhook_that_never_answers_holds_up_no_other_page() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let calls = webhook_that_never_answers(&w, ADA, 0).await?;
    let to_ada = w.policy("Payments", &[(&[CAT], 5), (&[ADA], 5)]).await?;
    let to_bob = w.policy("Search", &[(&[CAT], 5), (&[BOB], 5)]).await?;
    let adas = open(&w, STORM, to_ada).await?;
    let bobs = open(&w, 1, to_bob).await?;
    all_notified(&w, &adas, &["Cat"]).await?;
    all_notified(&w, &bobs, &["Cat"]).await?;

    within(SOON, "the second level", async {
        let at = Utc::now() + chrono::Duration::minutes(6);
        w.run_job_until(at, &|| false).await?;
        all_notified(&w, &bobs, &["Cat", "Bob"]).await?;
        all_notified(&w, &adas, &["Cat", "Ada"]).await
    })
    .await?;
    all_called(&calls).await?;
    assert!(on_their_way::left() > 0, "a call was answered");
    Ok(())
}

/// The same for what people are notified of later, by the rules that wait.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn later_notifications_do_not_wait_for_each_other() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let calls = webhook_that_never_answers(&w, ADA, 5).await?;
    for person in [ADA, BOB] {
        w.notify(person, 5).await?;
    }
    let to_ada = w.policy("Payments", &[(&[ADA], 60)]).await?;
    let to_bob = w.policy("Search", &[(&[BOB], 60)]).await?;
    let adas = open(&w, STORM, to_ada).await?;
    let bobs = open(&w, 1, to_bob).await?;
    all_notified(&w, &adas, &["Ada"]).await?;
    all_notified(&w, &bobs, &["Bob"]).await?;
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    within(SOON, "the later notifications", async {
        w.start_person_page_job(6).await?;
        all_notified(&w, &bobs, &["Bob", "Bob"]).await?;
        all_notified(&w, &adas, &["Ada", "Ada"]).await
    })
    .await?;
    all_called(&calls).await
}

/// Waits until the mail server has `messages` in hand at once.
async fn all_in_hand(w: &OnCallWorld, messages: usize) -> TestResult {
    within(SOON, "handing the mail server its messages", async {
        while w.mail.in_hand() < messages {
            sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    })
    .await
}

/// A mail server that answers nobody before it has thirty messages in hand: neither thirty people
/// of one level nor the pages of thirty incidents are emailed one after the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_mail_server_does_not_add_up() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    webhook_that_never_answers(&w, ADA, 0).await?;
    let mut level = vec![ADA];
    for number in 1..STORM {
        level.push(join(&w, number).await?);
    }
    let everybody = w.policy("Everybody", &[(&level, 60)]).await?;
    let payments = w.policy("Payments", &[(&[BOB], 5), (&[DAN], 5)]).await?;

    let no_answers = w.mail.mail_service.write().await;
    let incident = open(&w, 1, everybody).await?[0];
    all_in_hand(&w, STORM).await?;
    drop(no_answers);
    w.wait_for_people(Kind::Incident, incident, STORM).await?;

    let no_answers = w.mail.mail_service.write().await;
    let incidents = open(&w, STORM, payments).await?;
    all_in_hand(&w, STORM).await?;
    drop(no_answers);
    all_notified(&w, &incidents, &["Bob"]).await?;

    let no_answers = w.mail.mail_service.write().await;
    w.run_job_until(Utc::now() + chrono::Duration::minutes(6), &|| false)
        .await?;
    all_in_hand(&w, STORM).await?;
    drop(no_answers);
    all_notified(&w, &incidents, &["Bob", "Dan"]).await
}

/// Somebody new in the project, who is emailed at once about every page.
async fn join(w: &OnCallWorld, number: usize) -> TestResult<Uuid> {
    let person = Uuid::new_v4();
    let sql = format!(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ('{person}', 1, 'Person{number}', 'person{number}@example.com', 'person{number}');
           INSERT INTO "UserEmail" ("version", "projectId", "userId", "email", "verificationCode", "isVerified")
           VALUES (1, '{PROJECT}', '{person}', 'person{number}@oncall.example.com', '123456', true);"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&w.pool)
        .await?;
    w.add_to_team(TEAM, person, true).await?;
    w.notify(person, 0).await?;
    Ok(person)
}

/// More runs than the job has time for: it goes on where it stopped, so the last one's turn
/// comes too, and none is paged twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_whose_time_ran_out_goes_on_where_it_stopped() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA], 5), (&[BOB], 5)]).await?;
    let incidents = open(&w, 10, policy).await?;
    all_notified(&w, &incidents, &["Ada"]).await?;
    w.settle().await;
    // Only the last of them, in the job's order, is due.
    let last: Uuid = sqlx::query_scalar(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "lastEscalationRuleExecutedAt" = now() - interval '6 minutes'
           WHERE "_id" = (SELECT max("_id"::text)::uuid FROM "OnCallDutyPolicyExecutionLog")
           RETURNING "triggeredByIncidentId""#,
    )
    .fetch_one(&w.pool)
    .await?;

    for _ in 0..3 {
        let asked = AtomicUsize::new(0);
        w.run_job_until(Utc::now(), &|| asked.fetch_add(1, Ordering::SeqCst) >= 4)
            .await?;
    }
    assert_eq!(
        w.wait_for_people(Kind::Incident, last, 2).await?,
        ["Ada", "Bob"]
    );
    w.run_job(0).await?;
    let mut notified = 0;
    for incident in &incidents {
        notified += w.people_notified(Kind::Incident, *incident).await?.len();
    }
    assert_eq!(notified, incidents.len() + 1);
    Ok(())
}

/// Two workers that run the same jobs at the same moment, with several runs and people under way
/// in each, notify everybody once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_workers_notify_everybody_once() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    for person in [BOB, CAT, DAN] {
        w.notify(person, 10).await?;
    }
    let policy = w
        .policy("Payments", &[(&[ADA], 5), (&[BOB, CAT, DAN], 60)])
        .await?;
    let incidents = open(&w, 12, policy).await?;
    all_notified(&w, &incidents, &["Ada"]).await?;
    w.settle().await;

    tokio::try_join!(w.run_job(6), w.run_job(6))?;
    w.settle().await;
    for incident in &incidents {
        let mut people = w.people_notified(Kind::Incident, *incident).await?;
        people.sort_unstable();
        assert_eq!(people, ["Ada", "Bob", "Cat", "Dan"]);
    }

    tokio::try_join!(w.person_page_job(30), w.person_page_job(30))?;
    w.settle().await;
    for incident in &incidents {
        let mut people = w.people_notified(Kind::Incident, *incident).await?;
        people.sort_unstable();
        assert_eq!(people, ["Ada", "Bob", "Bob", "Cat", "Cat", "Dan", "Dan"]);
    }
    Ok(())
}

/// A server that stops waits for the pages on their way: each is sent, and its line says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_pages_on_their_way_can_be_waited_for() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let policy = w.policy("Payments", &[(&[ADA, BOB, CAT], 5)]).await?;
    let no_answers = w.mail.mail_service.write().await;
    let incident = open(&w, 1, policy).await?[0];
    all_in_hand(&w, 3).await?;
    let stop = tokio::spawn(on_their_way::finish());
    sleep(Duration::from_millis(100)).await;
    assert!(!stop.is_finished());
    drop(no_answers);
    stop.await?;
    assert_eq!(on_their_way::left(), 0);
    let mut people = w.people_notified(Kind::Incident, incident).await?;
    people.sort_unstable();
    assert_eq!(people, ["Ada", "Bob", "Cat"]);
    Ok(())
}
