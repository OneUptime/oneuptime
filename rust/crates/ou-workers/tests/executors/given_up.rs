//! `Monitor:SayWhatWasNotOpened` run as the worker runs it: the owners of a monitor hear that an
//! incident or an alert could not be opened, and nobody paged for it (#17754).

use super::fixtures::{deps, mail_to, server_email, Mailbox, TestResult};
use super::no_probe_can_check::{monitor, person, run};
use chrono::Utc;
use ou_workers::executors::monitors::{not_judged_job, not_opened_job, NotOpened};
use std::sync::Arc;
use uuid::Uuid;

#[tokio::test]
async fn owners_are_told_once_of_what_their_monitor_could_not_open() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', 'acme') RETURNING _id"#,
    )
    .fetch_one(&pool)
    .await?;
    let ben = person(&pool, project, "ben@example.com").await?;
    person(&pool, project, "cam@example.com").await?;
    let checkout = monitor(&pool, project, ben, Utc::now()).await?;
    let mailbox = Arc::new(Mailbox::default());
    server_email(&pool).await?;
    let deps = deps(&pool, Vec::new())
        .0
        .with_mail_service(mail_to(&pool, &mailbox));

    let disk = NotOpened::Incident("Disk of <db-1> is full".to_string());
    let of_disk = || not_opened_job(checkout, &disk, "criteria 1, series db-1");
    // While the owners cannot be read the job fails, so it is run again.
    sqlx::query(r#"ALTER TABLE "MonitorOwnerUser" RENAME TO "NotReadable""#)
        .execute(&pool)
        .await?;
    assert!(run(&deps, of_disk()).await.is_err());
    sqlx::query(r#"ALTER TABLE "NotReadable" RENAME TO "MonitorOwnerUser""#)
        .execute(&pool)
        .await?;
    assert_eq!(run(&deps, of_disk()).await?, 1);
    // A check finds every minute that it is to be opened.
    assert_eq!(run(&deps, of_disk()).await?, 0);
    let alert = NotOpened::Alert("Disk of db-2 is full".to_string());
    let of_another = not_opened_job(checkout, &alert, "criteria 1, series db-2");
    assert_eq!(run(&deps, of_another).await?, 1);
    assert_eq!(run(&deps, not_judged_job(checkout)).await?, 1);
    // A monitor that was deleted since has no owners to tell.
    run(&deps, not_judged_job(Uuid::new_v4())).await?;

    let sent = mailbox.sent.lock().clone();
    let expected = [
        (
            "[Incident Not Opened] Disk of <db-1> is full",
            "The incident &quot;Disk of &lt;db-1&gt; is full&quot; of the monitor Checkout could not be opened",
        ),
        (
            "[Alert Not Opened] Disk of db-2 is full",
            "The alert &quot;Disk of db-2 is full&quot; of the monitor Checkout could not be opened",
        ),
        (
            "[Not Evaluated] Checkout",
            "Something that was sent to the monitor Checkout could not be evaluated",
        ),
    ];
    let subjects: Vec<&str> = sent.iter().map(|email| email.subject.as_str()).collect();
    assert_eq!(subjects, expected.map(|(subject, _)| subject));
    let logs = format!("/dashboard/{project}/monitors/{checkout}/logs");
    for (email, (_, sentence)) in sent.iter().zip(expected) {
        assert_eq!(email.to, "ben@example.com");
        for part in [sentence, "nobody was paged for it", &logs] {
            assert!(email.html.contains(part), "{part}: {email:?}");
        }
    }
    Ok(())
}
