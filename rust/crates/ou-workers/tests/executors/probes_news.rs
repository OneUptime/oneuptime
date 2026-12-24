//! The jobs that tell the owners of monitors about their probes, run as the worker runs them:
//! that no probe is on, that one is again, and which monitors were given to a probe (#17107).

use super::fixtures::{deps, mail_to, server_email, Mailbox, TestResult};
use super::no_probe_can_check::{monitor, person, run};
use chrono::Utc;
use ou_jobs::EnqueueJob;
use ou_model_hooks::probe_flags::{TELL_OWNERS_OF_GIVEN_MONITORS_JOB, TELL_OWNERS_OF_PROBES_JOB};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use uuid::Uuid;

fn job(name: &str, data: Value) -> EnqueueJob {
    EnqueueJob::new("Worker", json!({ "jobName": name, "data": data }))
}

/// A project with two monitors that Ben owns: "Checkout", an API, and "Blog", a website.
struct Acme {
    checkout: Uuid,
    blog: Uuid,
    deps: ExecutorDeps,
    mailbox: Arc<Mailbox>,
}

impl Acme {
    async fn new(pool: &PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        let project: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Acme', 'acme') RETURNING _id"#,
        )
        .fetch_one(pool)
        .await?;
        let ben = person(pool, project, "ben@example.com").await?;
        // Cam owns nothing: she hears of none of it.
        person(pool, project, "cam@example.com").await?;
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (version, "projectId", "userId", "eventType", "alertByEmail")
               SELECT 1, "projectId", "userId", 'Send monitor notification when probe status changes', TRUE
               FROM "UserNotificationSetting" WHERE "projectId" = $1"#,
        )
        .bind(project)
        .execute(pool)
        .await?;
        let checkout = monitor(pool, project, ben, Utc::now()).await?;
        let steps = json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": {
                "requestType": "POST",
                "monitorDestination": {"_type": "URL", "value": "https://api.example.com/health"},
            },
        }]}});
        sqlx::query(
            r#"UPDATE "Monitor" SET "monitorType" = 'API', "monitorSteps" = $2 WHERE _id = $1"#,
        )
        .bind(checkout)
        .bind(steps)
        .execute(pool)
        .await?;
        let blog: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               SELECT 1, "projectId", 'Blog', 'blog', 'Website', "currentMonitorStatusId"
               FROM "Monitor" WHERE _id = $1 RETURNING _id"#,
        )
        .bind(checkout)
        .fetch_one(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorOwnerUser" (version, "projectId", "monitorId", "userId")
               VALUES (1, $1, $2, $3)"#,
        )
        .bind(project)
        .bind(blog)
        .bind(ben)
        .execute(pool)
        .await?;
        let mailbox = Arc::new(Mailbox::default());
        server_email(pool).await?;
        let deps = deps(pool, Vec::new())
            .0
            .with_mail_service(mail_to(pool, &mailbox));
        Ok(Self {
            checkout,
            blog,
            deps,
            mailbox,
        })
    }

    /// The emails since the last look: whom each went to, its subject, and what it says.
    fn sent(&self) -> Vec<(String, String, String)> {
        let sent = std::mem::take(&mut *self.mailbox.sent.lock());
        sent.into_iter()
            .map(|email| (email.to, email.subject, email.html))
            .collect()
    }
}

#[tokio::test]
async fn the_owners_of_a_monitor_hear_when_its_last_probe_is_off_and_when_one_is_on() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(&pool).await?;
    for (news, status, says) in [
        (
            "NoneOn",
            "Disabled",
            "No Probes Enabled. This monitor is not being monitored.",
        ),
        (
            "OneOn",
            "Enabled",
            "Probes Enabled. This monitor is now being monitored.",
        ),
        (
            "NoneAnswers",
            "Disconnected",
            "Probes for monitor Checkout are Disconnected.",
        ),
        (
            "OneAnswers",
            "Connected",
            "Probes for monitor Checkout are Connected.",
        ),
    ] {
        let told = job(
            TELL_OWNERS_OF_PROBES_JOB,
            json!({ "monitorId": acme.checkout, "news": news }),
        );
        assert_eq!(run(&acme.deps, told).await?, 1);
        let sent = acme.sent();
        let [(to, subject, html)] = sent.as_slice() else {
            return Err(format!("{news}: one email, to the owner: {sent:?}").into());
        };
        assert_eq!(to, "ben@example.com");
        assert_eq!(subject, &format!("[{status} Monitor Probes] Checkout"));
        for part in [says, status, "POST https://api.example.com/health"] {
            assert!(html.contains(part), "{news}: {part}: {html}");
        }
    }

    // A monitor that was deleted since has no owners to tell; a job that says nothing fails.
    let gone = json!({ "monitorId": Uuid::new_v4(), "news": "NoneOn" });
    run(&acme.deps, job(TELL_OWNERS_OF_PROBES_JOB, gone)).await?;
    assert!(acme.sent().is_empty());
    let nothing = json!({ "monitorId": acme.checkout });
    let told = run(&acme.deps, job(TELL_OWNERS_OF_PROBES_JOB, nothing)).await;
    assert!(told.is_err());
    Ok(())
}

/// The job is tried again when somebody could not be told: whoever was told hears it once.
#[tokio::test]
async fn nobody_hears_twice_which_monitors_a_probe_was_given() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(&pool).await?;
    let probe: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe" (version, key, name, slug, "probeVersion", "isGlobalProbe", "connectionStatus")
           VALUES (1, 'key', 'Frankfurt', 'frankfurt', '1.0.0', TRUE, 'connected') RETURNING _id"#,
    )
    .fetch_one(&pool)
    .await?;
    let monitors = [acme.checkout, acme.blog];
    let data = json!({ "probeId": probe, "monitorIds": monitors, "changeId": Uuid::new_v4() });
    let given = || job(TELL_OWNERS_OF_GIVEN_MONITORS_JOB, data.clone());

    acme.mailbox.is_away.store(true, Ordering::Relaxed);
    let not_told = run(&acme.deps, given()).await;
    assert!(not_told.is_err(), "{not_told:?}");
    acme.mailbox.is_away.store(false, Ordering::Relaxed);
    for emails in [1, 0] {
        run(&acme.deps, given()).await?;
        assert_eq!(acme.sent().len(), emails);
    }
    Ok(())
}

/// However many monitors were given to a probe, each person gets one message that lists theirs.
#[tokio::test]
async fn people_hear_once_which_of_their_monitors_a_probe_was_given() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::new(&pool).await?;
    let probe: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe" (version, key, name, slug, "probeVersion", "isGlobalProbe", "connectionStatus")
           VALUES (1, 'key', 'Frankfurt', 'frankfurt', '1.0.0', TRUE, 'connected') RETURNING _id"#,
    )
    .fetch_one(&pool)
    .await?;
    let given = || {
        let monitors = [acme.checkout, acme.blog];
        let data = json!({ "probeId": probe, "monitorIds": monitors });
        job(TELL_OWNERS_OF_GIVEN_MONITORS_JOB, data)
    };
    assert_eq!(run(&acme.deps, given()).await?, 2);
    let sent = acme.sent();
    let [(to, subject, html)] = sent.as_slice() else {
        return Err(format!("one email for both monitors: {sent:?}").into());
    };
    assert_eq!(to, "ben@example.com");
    assert_eq!(
        subject,
        "[Probe Connected] Frankfurt: 2 monitors being monitored again"
    );
    assert!(html.contains("Checkout") && html.contains("Blog"), "{html}");

    // The probe does not answer: that is told of the monitor that has no other.
    sqlx::query(r#"UPDATE "Probe" SET "connectionStatus" = 'disconnected' WHERE _id = $1"#)
        .bind(probe)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "Monitor" SET "isAllProbesDisconnectedFromThisMonitor" = TRUE WHERE _id = $1"#,
    )
    .bind(acme.blog)
    .execute(&pool)
    .await?;
    assert_eq!(run(&acme.deps, given()).await?, 1);
    let subjects: Vec<String> = acme
        .sent()
        .into_iter()
        .map(|(_, subject, _)| subject)
        .collect();
    assert_eq!(
        subjects,
        ["[Probe Disconnected] Frankfurt: 1 monitor not being monitored"]
    );
    Ok(())
}
