//! The later rules of a person's page (#18140): "call me after 5 minutes" comes with the job that
//! runs five minutes after the page was written, also when that job is a moment early.

use crate::failed_starts_pg::{open, run_sql};
use crate::on_call_world::{Kind, OnCallWorld, TestResult, BOB};
use uuid::Uuid;

/// Has the page about `record` be `age` old, and runs the job that sends what is due of it.
async fn job_at(w: &OnCallWorld, kind: Kind, record: Uuid, age: &str) -> TestResult {
    run_sql(
        w,
        &format!(
            r#"UPDATE "UserOnCallLog" SET "createdAt" = now() - interval '{age}'
               WHERE "{}" = '{record}'"#,
            kind.triggered_by()
        ),
    )
    .await?;
    w.person_page_job(0).await
}

/// How often Bob's rule ran for his page about `record`, its repeats included. Only a push goes
/// out again with a repeat.
async fn runs_of_rule(w: &OnCallWorld, kind: Kind, record: Uuid) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT count(*) FROM "UserOnCallLog" page,
               jsonb_object_keys(page."executedNotificationRules")
           WHERE page."{}" = $1"#,
        kind.triggered_by()
    )))
    .bind(record)
    .fetch_one(&w.pool)
    .await?)
}

/// A page is written a moment after its job began, so five minutes later it is a moment short
/// of five minutes old.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_later_rule_runs_with_the_job_that_comes_a_moment_early() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    w.notify(BOB, 5).await?;
    let policy = w.policy("Payments", &[(&[BOB], 30)]).await?;
    for kind in Kind::ALL {
        let record = open(&w, kind, policy).await?;
        for (age, times) in [
            ("4 minutes 30 seconds", 1),
            ("4 minutes 59 seconds", 2),
            ("5 minutes 59 seconds", 2),
        ] {
            job_at(&w, kind, record, age).await?;
            let told = w.people_notified(kind, record).await?;
            assert_eq!(told, vec!["Bob"; times], "{kind:?}, {age}");
        }
    }
    Ok(())
}

/// What is repeated until somebody answers is counted from the same moment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeat_comes_with_the_job_that_comes_a_moment_early() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    run_sql(
        &w,
        &format!(
            r#"UPDATE "UserNotificationRule" SET "repeatEveryMinutes" = 2 WHERE "userId" = '{BOB}'"#
        ),
    )
    .await?;
    let policy = w.policy("Payments", &[(&[BOB], 30)]).await?;
    for kind in Kind::ALL {
        let record = open(&w, kind, policy).await?;
        for (age, times) in [
            ("1 minute 30 seconds", 1),
            ("1 minute 59 seconds", 2),
            ("3 minutes 30 seconds", 2),
            ("3 minutes 59 seconds", 3),
        ] {
            job_at(&w, kind, record, age).await?;
            let runs = runs_of_rule(&w, kind, record).await?;
            assert_eq!(runs, times, "{kind:?}, {age}");
        }
    }
    Ok(())
}
