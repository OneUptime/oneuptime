//! A reminder's card names those a message of it went to and, apart, those none went to with why.
//! In the feed, a reminder that reached nobody says so.

use super::*;

/// A kind of record that owners are reminded of, and what its card says of it.
pub(super) struct Kind {
    noun: &'static str,
    pub(super) table: &'static str,
    pub(super) record_column: &'static str,
    pub(super) event_type: &'static str,
    pub(super) job: &'static str,
    route: &'static str,
    /// Its first state, with the flag of it, and the state its reminders stop at.
    states: [(&'static str, &'static str); 2],
    /// Makes one numbered 7 that is due, `$1`, in the project `$2` and the state `$3`, with a
    /// rule that reminds of it.
    due: &'static str,
    label: &'static str,
    check_in: &'static str,
}

pub(super) const INCIDENT: Kind = Kind {
    noun: "incident",
    table: "Incident",
    record_column: "incidentId",
    event_type: EVENT_INCIDENT_REMINDER,
    job: INCIDENT_JOB,
    route: "incidents",
    states: [
        ("Created", "isCreatedState"),
        ("Resolved", "isResolvedState"),
    ],
    due: r#"WITH severity AS (
                INSERT INTO "IncidentSeverity" ("projectId", "name", "slug", "color", "order", "version")
                VALUES ($2, 'Sev 1', 'sev-1', '#dc2626', 1, 1) RETURNING "_id"
            ),
            rule AS (
                INSERT INTO "IncidentReminderRule" ("projectId", "name", "order", "isEnabled",
                    "reminderIntervalInMinutes", "stopRemindersOnState", "version")
                VALUES ($2, 'Every half hour', 1, TRUE, 30, 'Resolved', 1)
            )
            INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "incidentNumber",
                "currentIncidentStateId", "incidentSeverityId", "declaredAt",
                "nextReminderNotificationAt", "version")
            SELECT $1, $2, 'Payments down', 'payments-down', 7, $3, "_id",
                   NOW() - INTERVAL '2 hours', NOW() - INTERVAL '1 minute', 1
            FROM severity"#,
    label: "Incident",
    check_in: "Incident status check-in",
};

pub(super) const ALERT: Kind = Kind {
    noun: "alert",
    table: "Alert",
    record_column: "alertId",
    event_type: EVENT_ALERT_REMINDER,
    job: ALERT_JOB,
    route: "alerts",
    states: [
        ("Created", "isCreatedState"),
        ("Resolved", "isResolvedState"),
    ],
    due: r#"WITH severity AS (
                INSERT INTO "AlertSeverity" ("projectId", "name", "slug", "color", "order", "version")
                VALUES ($2, 'Critical', 'critical', '#dc2626', 1, 1) RETURNING "_id"
            ),
            rule AS (
                INSERT INTO "AlertReminderRule" ("projectId", "name", "order", "isEnabled",
                    "reminderIntervalInMinutes", "stopRemindersOnState", "version")
                VALUES ($2, 'Every half hour', 1, TRUE, 30, 'Resolved', 1)
            )
            INSERT INTO "Alert" ("_id", "projectId", "title", "alertNumber",
                "currentAlertStateId", "alertSeverityId", "nextReminderNotificationAt", "version")
            SELECT $1, $2, 'Payments down', 7, $3, "_id", NOW() - INTERVAL '1 minute', 1
            FROM severity"#,
    label: "Alert",
    check_in: "Alert status check-in",
};

pub(super) const MAINTENANCE: Kind = Kind {
    noun: "maintenance event",
    table: "ScheduledMaintenance",
    record_column: "scheduledMaintenanceId",
    event_type: EVENT_SCHEDULED_MAINTENANCE_REMINDER,
    job: MAINTENANCE_JOB,
    route: "scheduled-maintenance-events",
    states: [("Ongoing", "isOngoingState"), ("Ended", "isEndedState")],
    due: r#"WITH rule AS (
                INSERT INTO "ScheduledMaintenanceReminderRule" ("projectId", "name", "order",
                    "isEnabled", "reminderIntervalInMinutes", "stopRemindersOnState", "version")
                VALUES ($2, 'Every half hour', 1, TRUE, 30, 'Ended', 1)
            )
            INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "slug",
                "scheduledMaintenanceNumber", "currentScheduledMaintenanceStateId", "startsAt",
                "endsAt", "nextReminderNotificationAt", "version")
            VALUES ($1, $2, 'Payments upgrade', 'payments-upgrade', 7, $3,
                    NOW() - INTERVAL '2 hours', NOW() + INTERVAL '2 hours',
                    NOW() - INTERVAL '1 minute', 1)"#,
    label: "Scheduled Maintenance",
    check_in: "Maintenance status check-in",
};

const KINDS: [Kind; 3] = [INCIDENT, ALERT, MAINTENANCE];

/// What the feed says, before their names, of owners who have the reminders off.
const OFF: &str = "Not notified, as this notification is off in their settings: ";

/// Whether `person` gets `event_type` by email.
pub(super) async fn tell_by_email(
    pool: &PgPool,
    person: Uuid,
    event_type: &str,
    is_told: bool,
) -> TestResult {
    let told = sqlx::query(
        r#"UPDATE "UserNotificationSetting" SET "alertByEmail" = $3
           WHERE "userId" = $1 AND "eventType" = $2"#,
    )
    .bind(person)
    .bind(event_type)
    .bind(is_told)
    .execute(pool)
    .await?;
    assert_eq!(told.rows_affected(), 1);
    Ok(())
}

/// A project of Ana, who is told of every reminder by email, and Bo, who is told of none.
pub(super) async fn people(pool: &PgPool) -> TestResult<(Uuid, [Uuid; 2])> {
    let (project_id, ana) = seed_project(pool, EVENT_INCIDENT_REMINDER).await?;
    let bo = Uuid::new_v4();
    sqlx::query(
        r#"WITH person AS (
               INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "version")
               VALUES ($2, 'bo@acme.test', 'Bo Owner', 'bo', TRUE, 1)
           ),
           address AS (
               INSERT INTO "UserEmail" ("projectId", "userId", "email", "isVerified",
                   "verificationCode", "version")
               VALUES ($1, $2, 'bo@acme.test', TRUE, '000000', 1)
           )
           INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
           SELECT $1, "_id", $2, TRUE, 1 FROM "Team" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .bind(bo)
    .execute(pool)
    .await?;
    for (person, event_type, is_told) in [
        (ana, EVENT_ALERT_REMINDER, true),
        (ana, EVENT_SCHEDULED_MAINTENANCE_REMINDER, true),
        (bo, EVENT_INCIDENT_REMINDER, false),
        (bo, EVENT_ALERT_REMINDER, false),
        (bo, EVENT_SCHEDULED_MAINTENANCE_REMINDER, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting"
               ("projectId", "userId", "eventType", "alertByEmail", "version")
               VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(project_id)
        .bind(person)
        .bind(event_type)
        .bind(is_told)
        .execute(pool)
        .await?;
    }
    Ok((project_id, [ana, bo]))
}

/// A record of `kind` in `project_id` whose reminder is due, owned by `owners`.
pub(super) async fn due(
    pool: &PgPool,
    kind: &Kind,
    project_id: Uuid,
    owners: &[Uuid],
) -> TestResult<Uuid> {
    let states = format!("{}State", kind.table);
    let [(first, is_first), (last, is_last)] = kind.states;
    let state = insert_state(pool, &states, project_id, first, 1, is_first).await?;
    insert_state(pool, &states, project_id, last, 2, is_last).await?;
    let record = Uuid::new_v4();
    sqlx::query(kind.due)
        .bind(record)
        .bind(project_id)
        .bind(state)
        .execute(pool)
        .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{}OwnerUser" ("projectId", "{}", "userId", "isOwnerNotified", "version")
           SELECT $1, $2, owner, TRUE, 1 FROM UNNEST($3::uuid[]) owner"#,
        kind.table, kind.record_column
    )))
    .bind(project_id)
    .bind(record)
    .bind(owners)
    .execute(pool)
    .await?;
    Ok(record)
}

fn emailed(mailbox: &Mailbox) -> Vec<String> {
    let emails = mailbox.take().into_iter();
    emails.map(|email| email.to).collect()
}

#[tokio::test]
async fn a_card_names_only_the_owners_a_message_went_to() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, [ana, bo]) = people(&pool).await?;
    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordedChannels::default());
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let deps = deps(&pool, &mailbox, &channels, &workflows);
    let dashboard = format!("https://app.example.com/dashboard/{project_id}");
    for kind in &KINDS {
        let label = kind.label;
        let record = due(&pool, kind, project_id, &[ana, bo]).await?;
        let cards = format!("{}Feed", kind.table);
        let named = format!(
            "[{label} #7]({dashboard}/{route}/{record})**",
            route = kind.route
        );

        assert_eq!(run(&deps, kind.job).await?, 1, "{label}");
        assert_eq!(emailed(&mailbox), ["ana@acme.test"], "{label}");
        let written = feed(&pool, &cards, kind.record_column, record).await?;
        assert_eq!(written.len(), 1, "{written:?}");
        let (card, names) = &written[0];
        let opening = format!("🔔 **Reminder sent to owners of {named}");
        assert!(card.starts_with(&opening), "{card}");
        let of_both = format!("- [Ana Owner]({dashboard}/users/{ana})\n\n{OFF}Bo Owner.\n");
        assert_eq!(names.as_deref(), Some(of_both.as_str()), "{label}");

        // Nobody gets the next one but the channels: what they read claims nothing else, and the
        // feed says that no owner did.
        tell_by_email(&pool, ana, kind.event_type, false).await?;
        make_due(&pool, kind.table, record).await?;
        assert_eq!(run(&deps, kind.job).await?, 1, "{label}");
        assert_eq!(emailed(&mailbox), Vec::<String>::new(), "{label}");
        let written = feed(&pool, &cards, kind.record_column, record).await?;
        assert_eq!(written.len(), 2, "{written:?}");
        let (card, names) = &written[1];
        let posted = channels.take();
        assert_eq!(posted.len(), 2, "{label}");
        let check_in = &posted[1].markdown;
        let opening = format!("🔔 **{} for {named}", kind.check_in);
        assert!(check_in.starts_with(&opening), "{check_in}");
        let nobody = format!(
            "No owners were reminded of this {}, as this notification is off in their settings.",
            kind.noun
        );
        assert_eq!(*card, format!("{check_in}\n\n{nobody}"));
        let of_both = format!("{OFF}Ana Owner, Bo Owner.\n");
        assert_eq!(names.as_deref(), Some(of_both.as_str()), "{label}");

        let nobody = |number: i32| (number, "Sent".to_string(), Some("NotWritten".to_string()));
        let of_second = deliveries(&pool, record).await?.split_off(2);
        assert_eq!(of_second, [nobody(2), nobody(2)], "{label}");
    }
    Ok(())
}

/// Whoever is tried again, and whoever nobody knows of, is named as such: that no owner was
/// reminded is said of none of them.
#[tokio::test]
async fn a_card_says_what_is_not_known_yet() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, [ana, bo]) = people(&pool).await?;
    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordedChannels::default());
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let deps = deps(&pool, &mailbox, &channels, &workflows);
    let incident = due(&pool, &INCIDENT, project_id, &[ana, bo]).await?;
    let cards = || feed(&pool, "IncidentFeed", "incidentId", incident);

    // The mail server does not answer. The channels hear of the incident at once.
    mailbox.is_away.store(true, Ordering::SeqCst);
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    let written = cards().await?;
    let [(card, names)] = written.as_slice() else {
        return Err(format!("one card: {written:?}").into());
    };
    assert!(card.starts_with("🔔 **Incident status check-in"), "{card}");
    assert_eq!(*card, channels.take()[0].markdown);
    let not_yet = "Not notified yet, and OneUptime tries again: Ana Owner.\n";
    let expected = format!("{OFF}Bo Owner.\n\n{not_yet}");
    assert_eq!(names.as_deref(), Some(expected.as_str()));

    // A run that stopped while it told Bo left the second reminder: whether he heard of it, nobody
    // knows.
    mailbox.is_away.store(false, Ordering::SeqCst);
    sqlx::query(
        r#"WITH first AS (DELETE FROM "OwnerNotificationDelivery")
           INSERT INTO "OwnerNotificationDelivery"
               ("projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
                "isProjectOwner", "status", "attempts", "attemptedAt", "feedStatus", "version")
           SELECT $1, 'IncidentReminder', $2, $2, 2, owner, FALSE, status, 1,
                  NOW() - INTERVAL '20 minutes', 'Pending', 1
           FROM (VALUES ($3::uuid, 'Pending'), ($4::uuid, 'Sending')) AS left_so (owner, status)"#,
    )
    .bind(project_id)
    .bind(incident)
    .bind(ana)
    .bind(bo)
    .execute(&pool)
    .await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    assert_eq!(emailed(&mailbox), ["ana@acme.test"]);
    let written = cards().await?;
    assert_eq!(written.len(), 2, "{written:?}");
    let expected = format!(
        "- [Ana Owner](https://app.example.com/dashboard/{project_id}/users/{ana})\n\nIt is not known whether this reached them: Bo Owner.\n"
    );
    assert_eq!(written[1].1.as_deref(), Some(expected.as_str()));
    Ok(())
}

/// Its rule reminds the owners alone. While no owner has it, no card says that they do: the feed
/// says once that nobody does, and why, and not again until somebody did.
#[tokio::test]
async fn a_reminder_that_nobody_gets_has_no_card_until_somebody_does() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, [ana, bo]) = people(&pool).await?;
    let mailbox = Arc::new(Mailbox::default());
    let channels = Arc::new(RecordedChannels::default());
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let deps = deps(&pool, &mailbox, &channels, &workflows);
    let incident = due(&pool, &INCIDENT, project_id, &[ana]).await?;
    sqlx::query(r#"UPDATE "IncidentReminderRule" SET "reminderTarget" = 'OwnersOnly'"#)
        .execute(&pool)
        .await?;
    let cards = || feed(&pool, "IncidentFeed", "incidentId", incident);
    let row = |number: i32, status: &str, feed: &str| {
        (number, status.to_string(), Some(feed.to_string()))
    };
    let of_nobody = (
        "No owners were reminded of this incident, as this notification is off in their settings."
            .to_string(),
        Some(format!("{OFF}Ana Owner.\n")),
    );

    // She has it off, and so she has at the next one.
    tell_by_email(&pool, ana, EVENT_INCIDENT_REMINDER, false).await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    make_due(&pool, "Incident", incident).await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    assert_eq!(cards().await?, std::slice::from_ref(&of_nobody));
    assert_eq!(
        deliveries(&pool, incident).await?,
        [row(1, "Sent", "NotWritten"), row(2, "Sent", "NotWritten")]
    );

    // The mail server does not answer: the run that reaches her writes the card.
    tell_by_email(&pool, ana, EVENT_INCIDENT_REMINDER, true).await?;
    mailbox.is_away.store(true, Ordering::SeqCst);
    make_due(&pool, "Incident", incident).await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    assert_eq!(cards().await?.len(), 1);
    assert_eq!(
        deliveries(&pool, incident).await?.last(),
        Some(&row(3, "Pending", "Pending"))
    );

    mailbox.is_away.store(false, Ordering::SeqCst);
    sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "attemptedAt" = "attemptedAt" - INTERVAL '10 minutes' WHERE "status" = 'Pending'"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    assert_eq!(emailed(&mailbox), ["ana@acme.test"]);
    let written = cards().await?;
    assert_eq!(written.len(), 2, "{written:?}");
    let names = written[1].1.as_deref().unwrap_or_default();
    assert!(names.starts_with("- [Ana Owner]"), "{names}");
    assert_eq!(
        deliveries(&pool, incident).await?.last(),
        Some(&row(3, "Sent", "Written"))
    );

    // She turns it off again: that is news. With no owner of its own left, so is that the
    // project's owners, who are to hear of it then, do not.
    tell_by_email(&pool, ana, EVENT_INCIDENT_REMINDER, false).await?;
    make_due(&pool, "Incident", incident).await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    assert_eq!(cards().await?.split_off(2), [of_nobody]);
    sqlx::query(r#"DELETE FROM "IncidentOwnerUser" WHERE "incidentId" = $1"#)
        .bind(incident)
        .execute(&pool)
        .await?;
    tell_by_email(&pool, bo, EVENT_INCIDENT_REMINDER, true).await?;
    make_due(&pool, "Incident", incident).await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    assert_eq!(emailed(&mailbox), ["bo@acme.test"]);
    tell_by_email(&pool, bo, EVENT_INCIDENT_REMINDER, false).await?;
    make_due(&pool, "Incident", incident).await?;
    assert_eq!(run(&deps, INCIDENT_JOB).await?, 1);
    assert_eq!(
        cards().await?.split_off(4),
        [(
            "None of the Project Owners were reminded of this incident, as this notification is off in their settings. It has no owners yet."
                .to_string(),
            Some(format!("{OFF}Ana Owner, Bo Owner.\n")),
        )]
    );
    assert!(channels.posted().is_empty());
    Ok(())
}
