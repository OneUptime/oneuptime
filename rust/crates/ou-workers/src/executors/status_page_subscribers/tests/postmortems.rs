//! A postmortem leaves the team in the message that publishes it, and in no other. One published
//! while its incident is hidden waits for the update that shows the incident.

use super::subscribed::{Subscribed, TestResult};
use super::*;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy};
use ou_model_hooks::resource_defaults::{
    register_subscriber_notification_hooks, POSTMORTEM_HIDDEN_INCIDENT_MESSAGE,
    POSTMORTEM_NOT_SHOWN_MESSAGE, POSTMORTEM_NO_NOTE_MESSAGE,
};

const PUBLISHED: SubscriberNotificationJobKind =
    SubscriberNotificationJobKind::IncidentPostmortemPublished;

const DRAFT: &str = "DRAFT-SECRET: Dave deleted the database, do not tell customers.";

/// The messages about an incident that are not its postmortem's.
const OTHER_MESSAGES: [SubscriberNotificationJobKind; 4] = [
    SubscriberNotificationJobKind::IncidentCreated,
    SubscriberNotificationJobKind::IncidentNoteCreated,
    SubscriberNotificationJobKind::IncidentNoteUpdated,
    SubscriberNotificationJobKind::IncidentStateChanged,
];

#[tokio::test]
async fn a_postmortem_is_only_in_the_message_that_publishes_it() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    for is_published in [false, true] {
        let incident = shop
            .incident(json!({
                "postmortemNote": DRAFT,
                "showPostmortemOnStatusPage": is_published,
                "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true,
                "subscriberNotificationStatusOnIncidentCreated": "Pending",
                "notifySubscribersOnPostmortemPublished": true,
                "subscriberNotificationStatusOnPostmortemPublished": "Pending",
            }))
            .await?;
        let note = |note: &str, created: &str, updated: &str| {
            json!({
                "incidentId": incident,
                "note": note,
                "isPublished": true,
                "shouldStatusPageSubscribersBeNotifiedOnNoteCreated": true,
                "subscriberNotificationStatusOnNoteCreated": created,
                "subscriberNotificationStatusOnNoteUpdated": updated,
            })
        };
        let new_note = note("We are on it.", "Pending", "Skipped");
        let new_note = shop.row("IncidentPublicNote", new_note).await?;
        let edited = note("We fixed it.", "Success", "Pending");
        let edited = shop.row("IncidentPublicNote", edited).await?;
        let state = json!({ "name": "Fixing", "color": "#2563eb", "order": 2 });
        let state = shop.row("IncidentState", state).await?;
        let moved = json!({
            "incidentId": incident,
            "incidentStateId": state,
            "startsAt": Utc::now(),
            "shouldStatusPageSubscribersBeNotified": true,
            "subscriberNotificationStatus": "Pending",
        });
        let moved = shop.row("IncidentStateTimeline", moved).await?;

        for (kind, record) in OTHER_MESSAGES
            .into_iter()
            .zip([incident, new_note, edited, moved])
        {
            let payload = load_event_payload(&shop.pool, kind, record, shop.project, Utc::now())
                .await?
                .ok_or("nothing to tell")?;
            assert_eq!(payload.postmortem_markdown, None, "{kind:?}");

            let sent = shop.told_by(kind).await?;
            let [only] = sent.as_slice() else {
                return Err(format!("{kind:?}: {} messages", sent.len()).into());
            };
            assert_eq!(only["eventType"], kind.meta().webhook_event_type);
            assert!(only["data"].get("postmortemNote").is_none(), "{only}");
            assert!(!only.to_string().contains("DRAFT-SECRET"), "{only}");
        }

        let sent = shop.told_by(PUBLISHED).await?;
        let told: Vec<&Value> = sent.iter().map(|m| &m["data"]["postmortemNote"]).collect();
        let published = json!(DRAFT);
        assert_eq!(told, vec![&published; usize::from(is_published)]);
    }
    Ok(())
}

#[test]
fn a_template_of_another_message_does_not_get_the_postmortem() {
    let page = page_dated_in(&json!(["UTC"]));
    let translator = ServerTranslator::plain(Some("en"));
    let payload = EventNotificationPayload {
        project_id: page.project_id,
        title: "Checkout is down".to_string(),
        description_markdown: "Orders fail.".to_string(),
        summary_markdown: String::new(),
        details_path: String::new(),
        incident_number: "7".to_string(),
        severity_name: None,
        severity_color: None,
        state_name: None,
        state_color: None,
        note_markdown: None,
        postmortem_markdown: Some(DRAFT.to_string()),
        posted_at: None,
        starts_at: None,
        ends_at: None,
        incident_labels: Vec::new(),
        incident_custom_fields: IncidentCustomFields::default(),
        monitor_ids: Vec::new(),
        incident_reaches: None,
        explicit_page_ids: None,
        already_notified_pages: HashSet::new(),
        incident_id: Some(Uuid::new_v4()),
        episode_id: None,
        scheduled_maintenance_id: None,
        announcement_id: None,
    };
    let template = "{{incidentTitle}}: {{postmortemNote}} {{incidentPostmortem}}";
    let filled = |kind| {
        let context = EventRenderContext {
            kind,
            page: &page,
            payload: &payload,
            resources_names: &[],
            details_url: "https://status.shop.example/incidents/7",
            unsubscribe_url: "https://status.shop.example/unsubscribe",
        };
        let (email, plain) = build_event_template_vars(&context, "", &translator);
        let safe = HashSet::from(["postmortemNote", "incidentPostmortem"]);
        (
            compile_email_body_template(template, &email, &safe),
            compile_plain_template(template, &plain),
        )
    };
    let as_written = "Checkout is down: {{postmortemNote}} {{incidentPostmortem}}".to_string();
    for kind in OTHER_MESSAGES {
        assert_eq!(filled(kind), (as_written.clone(), as_written.clone()));
    }
    let (html, text) = filled(PUBLISHED);
    assert_eq!(text, format!("Checkout is down: {DRAFT} {DRAFT}"));
    assert_eq!(
        html.matches("Dave deleted the database").count(),
        2,
        "{html}"
    );
}

/// What the version before wrote for every postmortem that it did not send.
const WORDS_BEFORE: &str = "Postmortem is not published on status page.";

/// Updates an incident as the Dashboard and the API do: with the hooks that queue its postmortem.
async fn update(shop: &Subscribed, incident: Uuid, change: &Value) -> TestResult {
    let mut hooks = PgHookRegistry::new();
    register_subscriber_notification_hooks(&mut hooks)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(shop.pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let change = change.as_object().cloned().unwrap_or_default();
    let changed = service
        .update_by(
            find_table("Incident").ok_or("no table")?,
            UpdateBy::by_id(incident, change, InteractionProps::root()),
        )
        .await?;
    assert_eq!(changed, 1);
    Ok(())
}

/// An incident whose postmortem waits for the job.
fn waiting(with: Value) -> Value {
    let mut incident = json!({
        "postmortemNote": "A disk was full.",
        "showPostmortemOnStatusPage": true,
        "notifySubscribersOnPostmortemPublished": true,
        "subscriberNotificationStatusOnPostmortemPublished": "Pending",
    });
    if let (Some(incident), Value::Object(with)) = (incident.as_object_mut(), with) {
        incident.extend(with);
    }
    incident
}

#[tokio::test]
async fn the_postmortem_of_a_hidden_incident_is_sent_once_when_the_incident_is_shown() -> TestResult
{
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let publish = json!({
        "postmortemNote": "A disk was full.",
        "showPostmortemOnStatusPage": true,
        "notifySubscribersOnPostmortemPublished": true,
    });
    for (hidden, shown) in [
        (
            json!({ "isVisibleOnStatusPage": false }),
            json!({ "isVisibleOnStatusPage": true }),
        ),
        (json!({ "isPrivate": true }), json!({ "isPrivate": false })),
    ] {
        let incident = shop.incident(hidden.clone()).await?;
        update(&shop, incident, &publish).await?;
        assert_eq!(shop.told_by(PUBLISHED).await?, Vec::<Value>::new());
        assert!(shop.emailed().await.is_empty());
        let (status, message) = shop.ended(PUBLISHED, incident).await?;
        assert_eq!(status, "Skipped");
        assert_eq!(message.as_deref(), Some(POSTMORTEM_HIDDEN_INCIDENT_MESSAGE));

        update(&shop, incident, &shown).await?;
        let sent = shop.told_by(PUBLISHED).await?;
        let [only] = sent.as_slice() else {
            return Err(format!("{} messages", sent.len()).into());
        };
        assert_eq!(only["eventType"], "IncidentPostmortemPublished");
        assert_eq!(only["data"]["postmortemNote"], "A disk was full.");
        let emailed = shop.emailed().await;
        let [(to, subject)] = emailed.as_slice() else {
            return Err(format!("{emailed:?}").into());
        };
        assert_eq!(to, "reader@example.com");
        assert!(subject.contains("Checkout is down"), "{subject}");

        // Hidden and shown again: subscribers have it.
        update(&shop, incident, &hidden).await?;
        update(&shop, incident, &shown).await?;
        assert_eq!(shop.told_by(PUBLISHED).await?, Vec::<Value>::new());
        assert!(shop.emailed().await.is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn a_postmortem_that_is_off_or_has_no_note_does_not_wait_for_its_incident() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    for is_visible in [true, false] {
        for (with, reason) in [
            (
                json!({ "showPostmortemOnStatusPage": false }),
                POSTMORTEM_NOT_SHOWN_MESSAGE,
            ),
            (
                json!({ "postmortemNote": null }),
                POSTMORTEM_NO_NOTE_MESSAGE,
            ),
            (
                json!({ "postmortemNote": " \n" }),
                POSTMORTEM_NO_NOTE_MESSAGE,
            ),
        ] {
            let mut incident = waiting(with.clone());
            incident["isVisibleOnStatusPage"] = json!(is_visible);
            let incident = shop.incident(incident).await?;
            assert_eq!(shop.told_by(PUBLISHED).await?, Vec::<Value>::new());
            let ended = shop.ended(PUBLISHED, incident).await?;
            let expected = ("Skipped".to_string(), Some(reason.to_string()));
            assert_eq!(ended, expected, "{with}");
        }
    }
    Ok(())
}

/// Waits until a statement of the database waits for a lock.
async fn until_a_statement_waits(pool: &PgPool) -> TestResult {
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM pg_stat_activity
               WHERE datname = current_database() AND wait_event_type = 'Lock'"#,
        )
        .fetch_one(pool)
        .await?;
        if waiting > 0 {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    Err("no statement waited for a lock".into())
}

#[tokio::test]
async fn a_postmortem_that_can_be_sent_once_the_job_has_read_it_is_sent_by_the_next_run(
) -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    for (before, change) in [
        (
            json!({ "isVisibleOnStatusPage": false }),
            r#""isVisibleOnStatusPage" = TRUE"#,
        ),
        (
            json!({ "showPostmortemOnStatusPage": false }),
            r#""showPostmortemOnStatusPage" = TRUE"#,
        ),
    ] {
        let incident = shop.incident(waiting(before)).await?;
        // The update has written its row and commits once the job, which read the incident as it
        // was, waits to skip it.
        let mut update = shop.pool.begin().await?;
        let sql = format!(
            r#"UPDATE "Incident" SET {change}, "version" = "version" + 1 WHERE "_id" = $1"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(incident)
            .execute(&mut *update)
            .await?;
        let (told, updated) = tokio::join!(shop.told_by(PUBLISHED), async {
            until_a_statement_waits(&shop.pool).await?;
            update.commit().await?;
            TestResult::Ok(())
        });
        updated?;
        assert_eq!(told?, Vec::<Value>::new());
        assert_eq!(shop.ended(PUBLISHED, incident).await?.0, "Pending");

        assert_eq!(shop.told_by(PUBLISHED).await?.len(), 1);
        assert_eq!(shop.ended(PUBLISHED, incident).await?.0, "Success");
    }
    Ok(())
}

#[tokio::test]
async fn a_postmortem_the_version_before_skipped_waits_for_its_hidden_incident() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let skipped = |with: Value| {
        let mut incident = waiting(with);
        incident["subscriberNotificationStatusOnPostmortemPublished"] = json!("Skipped");
        incident["subscriberNotificationStatusMessageOnPostmortemPublished"] = json!(WORDS_BEFORE);
        incident
    };
    let hidden = json!({ "isVisibleOnStatusPage": false });
    let mut incidents = Vec::new();
    for (with, expected) in [
        (hidden.clone(), POSTMORTEM_HIDDEN_INCIDENT_MESSAGE),
        (
            json!({ "isPrivate": true }),
            POSTMORTEM_HIDDEN_INCIDENT_MESSAGE,
        ),
        // Shown since: its postmortem has been on the page for a while.
        (json!({}), WORDS_BEFORE),
        (
            json!({ "isVisibleOnStatusPage": false, "showPostmortemOnStatusPage": false }),
            WORDS_BEFORE,
        ),
        (
            json!({ "isVisibleOnStatusPage": false, "postmortemNote": " \n" }),
            WORDS_BEFORE,
        ),
    ] {
        incidents.push((shop.incident(skipped(with)).await?, expected));
    }
    let migration = ou_db_pg::rust_schema_migrations()
        .into_iter()
        .find(|migration| migration.name == "MarkPostmortemsWaitingForHiddenIncidents")
        .ok_or("no migration")?;
    // Twice, as an upgrade that was interrupted may.
    for _ in 0..2 {
        sqlx::raw_sql(sqlx::AssertSqlSafe(migration.sql.as_str()))
            .execute(&shop.pool)
            .await?;
        for (incident, expected) in &incidents {
            let (status, message) = shop.ended(PUBLISHED, *incident).await?;
            assert_eq!(status, "Skipped");
            assert_eq!(message.as_deref(), Some(*expected));
        }
    }

    for (incident, _) in &incidents {
        update(&shop, *incident, &hidden).await?;
        update(&shop, *incident, &json!({ "isVisibleOnStatusPage": true })).await?;
    }
    // The private one is still hidden, and the others never waited for their incident.
    assert_eq!(shop.told_by(PUBLISHED).await?.len(), 1);
    assert_eq!(shop.ended(PUBLISHED, incidents[0].0).await?.0, "Success");
    Ok(())
}
