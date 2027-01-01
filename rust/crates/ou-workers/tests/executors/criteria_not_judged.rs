//! `Monitor:SayWhichCriteriaAreNotJudged` run as the worker runs it: the owners of the monitor
//! hear which of its criteria nobody can judge (#17765), or why none of them is.

use super::fixtures::{deps, mail_to, server_email, Mailbox, TestResult};
use super::no_probe_can_check::{monitor, person, run};
use chrono::Utc;
use ou_workers::executors::monitors::{criteria_not_judged_job, monitor_over_limit_job};
use std::sync::Arc;
use uuid::Uuid;

#[tokio::test]
async fn owners_are_told_which_criteria_of_a_monitor_are_not_judged() -> TestResult {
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

    let criteria = ["More errors than usual", "Load & <queue>"].map(str::to_string);
    let job = criteria_not_judged_job(checkout, &criteria);
    // While the owners cannot be read the job fails, so it is run again (#17806).
    sqlx::query(r#"ALTER TABLE "MonitorOwnerUser" RENAME TO "NotReadable""#)
        .execute(&pool)
        .await?;
    assert!(run(&deps, job.clone()).await.is_err());
    sqlx::query(r#"ALTER TABLE "NotReadable" RENAME TO "MonitorOwnerUser""#)
        .execute(&pool)
        .await?;
    assert_eq!(run(&deps, job).await?, 1);
    let sent = mailbox.sent.lock().clone();
    let [email] = sent.as_slice() else {
        return Err(format!("one email, to the owner: {sent:?}").into());
    };
    assert_eq!(email.to, "ben@example.com");
    assert_eq!(email.subject, "[Monitor Criteria Not Judged] Checkout");
    let link = format!("/dashboard/{project}/monitors/{checkout}");
    for part in [
        "&quot;More errors than usual&quot;, &quot;Load &amp; &lt;queue&gt;&quot;",
        "could not read the earlier data",
        "or could not run a condition&#39;s JavaScript expression to its end",
        "resolve none",
        &link,
    ] {
        assert!(email.html.contains(part), "{part}: {email:?}");
    }

    // A monitor that was deleted since has no owners to tell.
    let gone = criteria_not_judged_job(Uuid::new_v4(), &criteria);
    run(&deps, gone).await?;
    assert_eq!(mailbox.sent.lock().len(), 1);

    let why = "The queries of this monitor took longer than 270 seconds together. Add <filters>.";
    let job = monitor_over_limit_job(checkout, why);
    assert_eq!(run(&deps, job).await?, 1);
    let sent = mailbox.sent.lock().clone();
    let [_, email] = sent.as_slice() else {
        return Err(format!("one more email: {sent:?}").into());
    };
    assert_eq!(email.to, "ben@example.com");
    assert_eq!(email.subject, "[Monitor Not Judged] Checkout");
    for part in [
        "For more than an hour OneUptime could not judge the monitor Checkout. The queries of \
         this monitor took longer than 270 seconds together. Add &lt;filters&gt;. Until that is \
         changed, the monitor opens no incidents or alerts, and resolves none.",
        &link,
    ] {
        assert!(email.html.contains(part), "{part}: {email:?}");
    }
    Ok(())
}
