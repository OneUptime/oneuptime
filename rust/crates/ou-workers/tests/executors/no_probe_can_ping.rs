//! `Monitor:SayWhetherAProbeCanCheck` for a monitor that is pinged (#17751): none of its probes can
//! send a ping.

use super::fixtures::{deps, mail_to, server_email, Mailbox, TestResult};
use super::no_probe_can_check::{monitor, person, run, says};
use chrono::Utc;
use ou_workers::executors::monitors::no_probe_can_ping_job;
use std::sync::Arc;
use uuid::Uuid;

/// It is handed to its probe all the while, which says nothing of whether the probe can check it.
#[tokio::test]
async fn a_monitor_no_probe_can_ping_says_why_while_it_is_handed_out() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', 'acme') RETURNING _id"#,
    )
    .fetch_one(&pool)
    .await?;
    let ben = person(&pool, project, "ben@example.com").await?;
    let shop = monitor(&pool, project, ben, Utc::now()).await?;
    for statement in [
        r#"UPDATE "Monitor" SET "monitorType" = 'Ping'"#,
        r#"UPDATE "MonitorProbe" SET "lastPingAt" = now() + interval '1 minute'"#,
    ] {
        sqlx::query(statement).execute(&pool).await?;
    }
    let mailbox = Arc::new(Mailbox::default());
    server_email(&pool).await?;
    let deps = deps(&pool, Vec::new())
        .0
        .with_mail_service(mail_to(&pool, &mailbox));

    let job = no_probe_can_ping_job(shop, "It has no CAP_NET_RAW.");
    assert_eq!(run(&deps, job).await?, 1);
    assert_eq!(
        says(&pool, shop).await?.as_deref(),
        Some("It has no CAP_NET_RAW.")
    );
    let sent = mailbox.sent.lock().clone();
    let [email] = sent.as_slice() else {
        return Err(format!("one email: {sent:?}").into());
    };
    assert_eq!(email.to, "ben@example.com");
    assert_eq!(email.subject, "[Monitor Not Checked] Checkout");
    let why = "Its probes cannot send pings. It has no CAP_NET_RAW.";
    assert!(format!("{email:?}").contains(why), "{email:?}");
    Ok(())
}
