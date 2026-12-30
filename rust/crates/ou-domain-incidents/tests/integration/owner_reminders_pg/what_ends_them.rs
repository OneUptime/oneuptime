//! What a reminder says by the rule that sends it and by where its record stands: what ends the
//! reminders, and when a maintenance starts that has not yet.

use super::whom_cards_name::{due, people, tell_by_email, ALERT, INCIDENT, MAINTENANCE};
use super::*;

/// The one email that went out.
fn the_email(mailbox: &Mailbox) -> TestResult<EmailMessage> {
    let mut sent = mailbox.take();
    match (sent.pop(), sent.is_empty()) {
        (Some(email), true) => Ok(email),
        (last, _) => Err(format!("not one email: {last:?}, {sent:?}").into()),
    }
}

/// The maintenance `event` is in the state called `name` since `ago` ago.
async fn moved(pool: &PgPool, event: Uuid, name: &str, ago: &str) -> TestResult {
    let moved = sqlx::query(
        r#"WITH state AS (
               SELECT "_id", "projectId" FROM "ScheduledMaintenanceState" WHERE "name" = $2
           ),
           line AS (
               INSERT INTO "ScheduledMaintenanceStateTimeline" ("projectId",
                   "scheduledMaintenanceId", "scheduledMaintenanceStateId", "startsAt", "version")
               SELECT "projectId", $1, "_id", NOW() - $3::interval, 1 FROM state
           )
           UPDATE "ScheduledMaintenance"
           SET "currentScheduledMaintenanceStateId" = (SELECT "_id" FROM state)
           WHERE "_id" = $1"#,
    )
    .bind(event)
    .bind(name)
    .bind(ago)
    .execute(pool)
    .await?;
    assert_eq!(moved.rows_affected(), 1);
    Ok(())
}

/// The rule of the maintenance reminds before the event starts too, until it is `until`.
async fn remind_before_it_starts(pool: &PgPool, until: &str) -> TestResult {
    sqlx::query(
        r#"UPDATE "ScheduledMaintenanceReminderRule"
           SET "remindWhileScheduled" = TRUE, "stopRemindersOnState" = $1"#,
    )
    .bind(until)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn an_email_says_that_acknowledging_ends_the_reminders_where_the_rule_waits_for_it(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, [ana, _]) = people(&pool).await?;
    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordedChannels::default());
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let deps = deps(&pool, &mailbox, &channels, &workflows);
    for (kind, noun) in [(&INCIDENT, "incident"), (&ALERT, "alert")] {
        let record = due(&pool, kind, project_id, &[ana]).await?;
        for (stops, ended, end) in [
            ("Resolved", "resolved", "resolve"),
            ("Acknowledged", "acknowledged", "acknowledge"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{}ReminderRule" SET "stopRemindersOnState" = $1"#,
                kind.table
            )))
            .bind(stops)
            .execute(&pool)
            .await?;
            make_due(&pool, kind.table, record).await?;
            assert_eq!(run(&deps, kind.job).await?, 1, "{noun}, {stops}");
            let html = the_email(&mailbox)?.html;
            let says = format!(
                "until this {noun} is {ended}. To stop receiving them, {end} the {noun} or turn"
            );
            assert!(html.contains(&says), "{says}: {html}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn before_a_maintenance_starts_its_owners_and_channels_are_told_when() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, [ana, _]) = people(&pool).await?;
    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordedChannels::default());
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let deps = deps(&pool, &mailbox, &channels, &workflows);
    let event = due(&pool, &MAINTENANCE, project_id, &[ana]).await?;
    let states = "ScheduledMaintenanceState";
    insert_state(
        &pool,
        states,
        project_id,
        "Scheduled",
        0,
        "isScheduledState",
    )
    .await?;
    moved(&pool, event, "Scheduled", "6 days").await?;
    let starts_at: DateTime<Utc> = sqlx::query_scalar(
        r#"UPDATE "ScheduledMaintenance"
           SET "createdAt" = NOW() - INTERVAL '6 days',
               "startsAt" = NOW() + INTERVAL '2 hours 20 seconds',
               "endsAt" = NOW() + INTERVAL '4 hours'
           WHERE "_id" = $1 RETURNING "startsAt""#,
    )
    .bind(event)
    .fetch_one(&pool)
    .await?;
    let cards = || {
        feed(
            &pool,
            "ScheduledMaintenanceFeed",
            MAINTENANCE.record_column,
            event,
        )
    };

    remind_before_it_starts(&pool, "Ongoing").await?;
    assert_eq!(run(&deps, MAINTENANCE_JOB).await?, 1);
    let email = the_email(&mailbox)?;
    let starts_in = "starts in 2\u{a0}hours";
    assert!(email.subject.contains(starts_in), "{}", email.subject);
    for said in ["Starts At:", "until this maintenance event starts."] {
        assert!(email.html.contains(said), "{said}: {}", email.html);
    }
    for wrong in ["Started At:", "Open For:", "is completed"] {
        assert!(!email.html.contains(wrong), "{wrong}: {}", email.html);
    }
    let on = starts_at.format("%b %-d, %Y, %-I:%M %p UTC");
    let says = format!("is still **Scheduled** and starts in **2\u{a0}hours**, on **{on}**.");
    let written = cards().await?;
    assert!(written[0].0.ends_with(&says), "{says}: {written:?}");

    // The channels read the same where no owner gets it.
    tell_by_email(&pool, ana, MAINTENANCE.event_type, false).await?;
    make_due(&pool, MAINTENANCE.table, event).await?;
    assert_eq!(run(&deps, MAINTENANCE_JOB).await?, 1);
    let written = cards().await?;
    let posted: Vec<String> = channels
        .take()
        .into_iter()
        .map(|card| card.markdown)
        .collect();
    assert_eq!(posted.len(), 2);
    assert!(posted[1].starts_with("🔔 **Maintenance status check-in"));
    assert!(posted[1].ends_with(&says), "{says}: {posted:?}");
    // The feed says beside the same that no owner got it.
    let nobody = "No owners were reminded of this maintenance event, as this notification is off in their settings.";
    let in_the_feed = [posted[0].clone(), format!("{}\n\n{nobody}", posted[1])];
    assert_eq!([written[0].0.clone(), written[1].0.clone()], in_the_feed);

    // Somebody starts it before that: it is under way since then.
    tell_by_email(&pool, ana, MAINTENANCE.event_type, true).await?;
    moved(&pool, event, "Ongoing", "20 minutes").await?;
    remind_before_it_starts(&pool, "Completed").await?;
    make_due(&pool, MAINTENANCE.table, event).await?;
    assert_eq!(run(&deps, MAINTENANCE_JOB).await?, 1);
    let email = the_email(&mailbox)?;
    assert!(
        email.subject.contains("is still Ongoing"),
        "{}",
        email.subject
    );
    for said in [
        "Open For:",
        "Started At:",
        "until this maintenance event is completed.",
    ] {
        assert!(email.html.contains(said), "{said}: {}", email.html);
    }
    let written = cards().await?;
    let says = "is still **Ongoing** and has been open for **20\u{a0}minutes";
    assert!(written[2].0.contains(says), "{written:?}");
    Ok(())
}
