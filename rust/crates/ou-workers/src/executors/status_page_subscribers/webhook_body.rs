//! What a subscriber's webhook is sent about an event. Other systems read it, so its names and
//! values are those of the Node.js releases, and a state or severity is as the project stored it.

use super::event_on_page::EventOnPage;
use super::Subject;
use crate::node_dates::friendly_server_date;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use uuid::Uuid;

pub(super) fn webhook_body(event: &EventOnPage<'_>, unsubscribe_url: &str) -> Value {
    let (payload, page) = (event.payload, event.page);
    let subject = event.kind.subject();
    let description = payload.description.markdown.as_str();
    let severity = payload.severity_name.as_deref();
    let id = |id: Option<Uuid>| json!(id.map(|id| id.to_string()));
    let mut data = vec![
        ("title", json!(payload.title)),
        ("description", json!(description)),
        ("detailsUrl", json!(event.details_url)),
    ];
    match subject {
        Subject::Incident => data.extend([
            ("incidentId", id(payload.incident_id)),
            ("incidentNumber", json!(payload.incident_number)),
            ("incidentTitle", json!(payload.title)),
            ("incidentDescription", json!(description)),
            ("incidentSeverity", json!(severity.unwrap_or_default())),
            ("severity", json!(severity)),
            (
                "customFields",
                Value::Object(payload.incident_custom_fields.webhook_fields()),
            ),
        ]),
        Subject::Episode => data.extend([
            ("episodeId", id(payload.episode_id)),
            ("episodeTitle", json!(payload.title)),
            ("episodeDescription", json!(description)),
            ("incidentSeverity", json!(severity.unwrap_or_default())),
            ("severity", json!(severity)),
        ]),
        Subject::Maintenance => {
            let friendly = |at: Option<DateTime<Utc>>| {
                let date = at.map(|at| friendly_server_date(at, "en"));
                json!(date.unwrap_or_default())
            };
            let exact = |at: Option<DateTime<Utc>>| json!(at.map(|at| at.to_rfc3339()));
            data.extend([
                (
                    "scheduledMaintenanceId",
                    id(payload.scheduled_maintenance_id),
                ),
                ("scheduledMaintenanceTitle", json!(payload.title)),
                ("scheduledMaintenanceDescription", json!(description)),
                ("scheduledStartTime", friendly(payload.starts_at)),
                ("scheduledEndTime", friendly(payload.ends_at)),
                ("startsAt", exact(payload.starts_at)),
                ("endsAt", exact(payload.ends_at)),
            ]);
        }
        Subject::Announcement => data.extend([
            ("announcementId", id(payload.announcement_id)),
            ("announcementTitle", json!(payload.title)),
            ("announcementDescription", json!(description)),
        ]),
    }
    if subject != Subject::Announcement {
        data.push(("state", json!(payload.state_name)));
        // By these names only when the event moved to it: a system reads that as news.
        let name = match subject {
            Subject::Maintenance => "scheduledMaintenanceState",
            _ => "incidentState",
        };
        let new_state = payload.state_name.as_ref().filter(|_| payload.is_new_state);
        data.extend(new_state.map(|state| (name, json!(state))));
    }
    if subject != Subject::Announcement || !event.affected.is_empty() {
        data.push(("resourcesAffected", json!(event.affected.text)));
    }
    if let Some(note) = &payload.note {
        data.push(("note", json!(note.markdown)));
    }
    if let Some(postmortem) = payload.postmortem_in(event.kind) {
        data.push(("postmortemNote", json!(postmortem.markdown)));
    }
    let data = data
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value));
    json!({
        "eventType": event.kind.meta().webhook_event_type,
        "statusPageId": page.id.to_string(),
        "statusPageName": page.name,
        "statusPageUrl": page.url,
        "unsubscribeUrl": unsubscribe_url,
        "data": data.collect::<Map<String, Value>>(),
    })
}
