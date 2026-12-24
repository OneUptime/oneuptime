//! A postmortem leaves the team in the message that publishes it, and in no other.

use super::subscribed::{Subscribed, TestResult};
use super::*;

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
