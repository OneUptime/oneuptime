//! What a preview is asked for (Node's `SubscriberNotificationPreviewBuilder.parseRequest` and
//! `parseSendTestRequest`). A request that is none is refused with what is wrong with it, rather
//! than previewed as something else.

use chrono::{DateTime, Utc};
use ou_config::js;
use ou_model_hooks::report_schedule::parse_date_time;
use serde_json::{Map, Value};
use uuid::Uuid;

/// The longest title a preview takes.
const MAX_TITLE_LENGTH: usize = 1_000;

/// The longest description or note a preview takes.
const MAX_TEXT_LENGTH: usize = 100_000;

/// The most custom field values a preview takes, and how long they may be together as JSON: each
/// is rendered, and goes into the email of every status page.
const MAX_CUSTOM_FIELDS: usize = 250;
const MAX_CUSTOM_FIELDS_LENGTH: usize = 200_000;

/// The most ids one list of a request takes.
const MAX_IDS: usize = 1_000;

/// Which email is previewed, and what it tells.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum PreviewRequest {
    /// "Incident created", of an incident that is being declared.
    IncidentCreated(IncidentDraft),
    /// "Incident update", of a public note that is being written on an incident.
    PublicNoteCreated(PublicNoteDraft),
}

/// An incident that is being declared, as the form holds it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct IncidentDraft {
    pub(super) title: String,
    pub(super) description: String,
    pub(super) severity_id: Option<Uuid>,
    /// The state it starts in; none for the one the project starts them in.
    pub(super) state_id: Option<Uuid>,
    pub(super) monitor_ids: Vec<Uuid>,
    /// The status pages it is limited to; none when it is not limited.
    pub(super) status_page_ids: Vec<Uuid>,
    pub(super) label_ids: Vec<Uuid>,
    pub(super) custom_fields: Map<String, Value>,
    pub(super) is_private: bool,
    /// 'Notify Status Page Subscribers' is on.
    pub(super) is_notifying: bool,
}

/// A public note that is being written.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PublicNoteDraft {
    pub(super) incident_id: Uuid,
    /// The note, in Markdown.
    pub(super) text: String,
    /// When it will say it was posted; none for now.
    pub(super) posted_at: Option<DateTime<Utc>>,
}

impl PreviewRequest {
    /// The body of `POST /preview`.
    ///
    /// # Errors
    ///
    /// What is wrong with it, in a sentence.
    pub(super) fn read(body: &Value) -> Result<Self, String> {
        let request = object(Some(body), "The request")?;
        match request.get("event").and_then(Value::as_str) {
            Some("IncidentCreated") => {
                let incident = object(request.get("incident"), "incident")?;
                Ok(Self::IncidentCreated(IncidentDraft::read(incident)?))
            }
            Some("IncidentPublicNoteCreated") => Ok(Self::PublicNoteCreated(PublicNoteDraft {
                incident_id: id(request.get("incidentId"), "incidentId")?,
                text: text(request.get("note"), "note", MAX_TEXT_LENGTH)?,
                posted_at: date(request.get("postedAt"), "postedAt")?,
            })),
            _ => {
                Err("event must be one of: IncidentCreated, IncidentPublicNoteCreated.".to_owned())
            }
        }
    }

    /// The body of `POST /send-test`: a preview's, and the status page whose email to send. It
    /// takes no address: the test goes to whoever asks for it, and a `toEmail` is not read.
    ///
    /// # Errors
    ///
    /// What is wrong with it, in a sentence.
    pub(super) fn read_test(body: &Value) -> Result<(Self, Uuid), String> {
        let request = Self::read(body)?;
        Ok((request, id(body.get("statusPageId"), "statusPageId")?))
    }

    /// The name of the event, as a request and an answer say it.
    pub(super) const fn event(&self) -> &'static str {
        match self {
            Self::IncidentCreated(_) => "IncidentCreated",
            Self::PublicNoteCreated(_) => "IncidentPublicNoteCreated",
        }
    }
}

impl IncidentDraft {
    fn read(incident: &Map<String, Value>) -> Result<Self, String> {
        Ok(Self {
            title: text(incident.get("title"), "incident.title", MAX_TITLE_LENGTH)?,
            description: text(
                incident.get("description"),
                "incident.description",
                MAX_TEXT_LENGTH,
            )?,
            severity_id: picked(
                incident.get("incidentSeverityId"),
                "incident.incidentSeverityId",
            )?,
            state_id: picked(
                incident.get("currentIncidentStateId"),
                "incident.currentIncidentStateId",
            )?,
            monitor_ids: ids(incident.get("monitorIds"), "incident.monitorIds")?,
            status_page_ids: ids(incident.get("statusPageIds"), "incident.statusPageIds")?,
            label_ids: ids(incident.get("labelIds"), "incident.labelIds")?,
            custom_fields: custom_fields(incident.get("customFields"), "incident.customFields")?,
            is_private: incident.get("isPrivate") == Some(&Value::Bool(true)),
            // On unless it is switched off, as it is on the form.
            is_notifying: incident.get("shouldStatusPageSubscribersBeNotifiedOnIncidentCreated")
                != Some(&Value::Bool(false)),
        })
    }
}

/// A value of a request that is there: a `null` says as little as none.
fn said(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

fn object<'a>(value: Option<&'a Value>, name: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{name} must be an object."))
}

fn text(value: Option<&Value>, name: &str, max_length: usize) -> Result<String, String> {
    let Some(value) = said(value) else {
        return Ok(String::new());
    };
    let text = value
        .as_str()
        .ok_or_else(|| format!("{name} must be text."))?;
    if js::utf16_len(text) > max_length {
        return Err(format!(
            "{name} can be at most {max_length} characters long."
        ));
    }
    Ok(text.to_owned())
}

/// An id, written alone or as the clients send one, `{"_type":"ObjectID","value":...}`.
fn id(value: Option<&Value>, name: &str) -> Result<Uuid, String> {
    let text = match value {
        Some(Value::String(text)) => Some(text.as_str()),
        Some(Value::Object(id)) if id.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
            id.get("value").and_then(Value::as_str)
        }
        _ => None,
    };
    text.map(js::trim)
        // Written with its hyphens and nothing around it.
        .filter(|text| text.len() == 36)
        .and_then(|text| Uuid::try_parse(text).ok())
        .ok_or_else(|| format!("{name} must be a valid ID."))
}

/// The id of what a form lets people pick; none when they picked nothing.
fn picked(value: Option<&Value>, name: &str) -> Result<Option<Uuid>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(said)) if said.is_empty() => Ok(None),
        said => id(said, name).map(Some),
    }
}

/// A list of ids, each once.
fn ids(value: Option<&Value>, name: &str) -> Result<Vec<Uuid>, String> {
    let Some(value) = said(value) else {
        return Ok(Vec::new());
    };
    let listed = value
        .as_array()
        .ok_or_else(|| format!("{name} must be a list of IDs."))?;
    if listed.len() > MAX_IDS {
        return Err(format!("{name} can list at most {MAX_IDS} IDs."));
    }
    let mut ids = Vec::with_capacity(listed.len());
    for listed in listed {
        let id = id(Some(listed), name)?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

/// An incident's custom field values, bounded. Whether each fits its field is checked beside the
/// project's fields, as declaring an incident checks it.
fn custom_fields(value: Option<&Value>, name: &str) -> Result<Map<String, Value>, String> {
    let Some(value) = said(value) else {
        return Ok(Map::new());
    };
    let fields = object(Some(value), name)?;
    if fields.len() > MAX_CUSTOM_FIELDS {
        return Err(format!(
            "{name} can have at most {MAX_CUSTOM_FIELDS} values."
        ));
    }
    if js::utf16_len(&value.to_string()) > MAX_CUSTOM_FIELDS_LENGTH {
        return Err(format!(
            "{name} can be at most {MAX_CUSTOM_FIELDS_LENGTH} characters long in all."
        ));
    }
    Ok(fields.clone())
}

fn date(value: Option<&Value>, name: &str) -> Result<Option<DateTime<Utc>>, String> {
    let Some(value) = said(value).filter(|value| value.as_str() != Some("")) else {
        return Ok(None);
    };
    value
        .as_str()
        .and_then(parse_date_time)
        .map(Some)
        .ok_or_else(|| format!("{name} must be a date."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
    const OTHER_ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

    fn uuid(text: &str) -> Uuid {
        Uuid::try_parse(text).unwrap_or_default()
    }

    #[test]
    fn an_incident_is_read_as_the_form_sends_it() {
        let request = PreviewRequest::read(&json!({
            "event": "IncidentCreated",
            "incident": {
                "title": " Checkout is down ",
                "description": "We are on it.",
                "incidentSeverityId": ID,
                "currentIncidentStateId": OTHER_ID,
                "monitorIds": [ID.to_uppercase(), format!(" {ID} "), { "_type": "ObjectID", "value": OTHER_ID }],
                "statusPageIds": [OTHER_ID],
                "labelIds": null,
                "customFields": { "Region": "eu-west-1" },
                "isPrivate": false,
                "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true,
            },
        }));
        let mut fields = Map::new();
        fields.insert("Region".to_owned(), json!("eu-west-1"));
        assert_eq!(
            request,
            Ok(PreviewRequest::IncidentCreated(IncidentDraft {
                title: " Checkout is down ".to_owned(),
                description: "We are on it.".to_owned(),
                severity_id: Some(uuid(ID)),
                state_id: Some(uuid(OTHER_ID)),
                monitor_ids: vec![uuid(ID), uuid(OTHER_ID)],
                status_page_ids: vec![uuid(OTHER_ID)],
                label_ids: Vec::new(),
                custom_fields: fields,
                is_private: false,
                is_notifying: true,
            }))
        );
    }

    #[test]
    fn what_a_form_leaves_out_is_nothing_and_its_subscribers_are_told() {
        let empty = IncidentDraft {
            title: String::new(),
            description: String::new(),
            severity_id: None,
            state_id: None,
            monitor_ids: Vec::new(),
            status_page_ids: Vec::new(),
            label_ids: Vec::new(),
            custom_fields: Map::new(),
            is_private: false,
            is_notifying: true,
        };
        for incident in [
            json!({}),
            json!({ "title": null, "incidentSeverityId": "", "customFields": null, "isPrivate": "true" }),
            json!({ "currentIncidentStateId": null, "incidentSeverityId": null }),
            json!({ "currentIncidentStateId": "" }),
            json!({ "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": null }),
        ] {
            let body = json!({ "event": "IncidentCreated", "incident": incident });
            assert_eq!(
                PreviewRequest::read(&body),
                Ok(PreviewRequest::IncidentCreated(empty.clone())),
                "{body}"
            );
        }
        let quiet = json!({ "event": "IncidentCreated", "incident": {
            "isPrivate": true,
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": false,
        } });
        assert_eq!(
            PreviewRequest::read(&quiet),
            Ok(PreviewRequest::IncidentCreated(IncidentDraft {
                is_private: true,
                is_notifying: false,
                ..empty
            }))
        );
    }

    #[test]
    fn a_public_note_is_read_with_when_it_was_posted() {
        let read = |posted_at: Value| {
            PreviewRequest::read(&json!({
                "event": "IncidentPublicNoteCreated",
                "incidentId": ID,
                "note": "Fixed.\n",
                "postedAt": posted_at,
            }))
        };
        let note = |posted_at: Option<DateTime<Utc>>| {
            Ok(PreviewRequest::PublicNoteCreated(PublicNoteDraft {
                incident_id: uuid(ID),
                text: "Fixed.\n".to_owned(),
                posted_at,
            }))
        };
        assert_eq!(read(json!(null)), note(None));
        assert_eq!(read(json!("")), note(None));
        let at = DateTime::parse_from_rfc3339("2026-12-04T10:15:00Z")
            .ok()
            .map(|at| at.with_timezone(&Utc));
        assert!(at.is_some());
        assert_eq!(read(json!("2026-12-04T10:15:00.000Z")), note(at));
        for no_date in [json!("soon"), json!(12), json!(" "), json!({})] {
            assert_eq!(
                read(no_date.clone()),
                Err("postedAt must be a date.".to_owned()),
                "{no_date}"
            );
        }
    }

    #[test]
    fn what_is_wrong_with_a_request_is_said() {
        let incident =
            |incident: Value| json!({ "event": "IncidentCreated", "incident": incident });
        let many_ids = vec![ID; MAX_IDS + 1];
        let many_fields: Map<String, Value> = (0..=MAX_CUSTOM_FIELDS)
            .map(|at| (format!("Field {at}"), json!("x")))
            .collect();
        for (body, sentence) in [
            (json!([]), "The request must be an object."),
            (json!("event"), "The request must be an object."),
            (
                json!({}),
                "event must be one of: IncidentCreated, IncidentPublicNoteCreated.",
            ),
            (
                json!({ "event": "IncidentResolved" }),
                "event must be one of: IncidentCreated, IncidentPublicNoteCreated.",
            ),
            (
                json!({ "event": "IncidentCreated" }),
                "incident must be an object.",
            ),
            (incident(json!([])), "incident must be an object."),
            (
                incident(json!({ "title": 12 })),
                "incident.title must be text.",
            ),
            (
                incident(json!({ "title": "x".repeat(1_001) })),
                "incident.title can be at most 1000 characters long.",
            ),
            (
                incident(json!({ "description": "x".repeat(100_001) })),
                "incident.description can be at most 100000 characters long.",
            ),
            (
                incident(json!({ "incidentSeverityId": "high" })),
                "incident.incidentSeverityId must be a valid ID.",
            ),
            (
                incident(json!({ "currentIncidentStateId": ["Resolved"] })),
                "incident.currentIncidentStateId must be a valid ID.",
            ),
            (
                incident(json!({ "monitorIds": ID })),
                "incident.monitorIds must be a list of IDs.",
            ),
            (
                incident(json!({ "monitorIds": [ID, null] })),
                "incident.monitorIds must be a valid ID.",
            ),
            (
                incident(json!({ "statusPageIds": many_ids })),
                "incident.statusPageIds can list at most 1000 IDs.",
            ),
            (
                incident(json!({ "labelIds": [{ "_id": ID }] })),
                "incident.labelIds must be a valid ID.",
            ),
            (
                incident(json!({ "customFields": ["eu-west-1"] })),
                "incident.customFields must be an object.",
            ),
            (
                incident(json!({ "customFields": many_fields })),
                "incident.customFields can have at most 250 values.",
            ),
            (
                incident(json!({ "customFields": { "Impact": "x".repeat(200_000) } })),
                "incident.customFields can be at most 200000 characters long in all.",
            ),
            (
                json!({ "event": "IncidentPublicNoteCreated", "note": "Fixed." }),
                "incidentId must be a valid ID.",
            ),
            (
                json!({ "event": "IncidentPublicNoteCreated", "incidentId": ID, "note": ["Fixed."] }),
                "note must be text.",
            ),
        ] {
            assert_eq!(PreviewRequest::read(&body), Err(sentence.to_owned()));
        }
        // An id is written one way: not without its hyphens, nor in braces.
        for id in [ID.replace('-', ""), format!("{{{ID}}}"), String::new()] {
            let body = json!({ "event": "IncidentPublicNoteCreated", "incidentId": id });
            assert_eq!(
                PreviewRequest::read(&body),
                Err("incidentId must be a valid ID.".to_owned())
            );
        }
        // A length is counted as a text field counts it: an emoji is two.
        let emoji = incident(json!({ "title": "🔥".repeat(501) }));
        assert_eq!(
            PreviewRequest::read(&emoji),
            Err("incident.title can be at most 1000 characters long.".to_owned())
        );
        assert!(PreviewRequest::read(&incident(json!({ "title": "ü".repeat(1_000) }))).is_ok());
    }

    #[test]
    fn a_test_says_which_status_page_it_is_of() {
        let mut body = json!({ "event": "IncidentPublicNoteCreated", "incidentId": ID });
        assert_eq!(
            PreviewRequest::read_test(&body),
            Err("statusPageId must be a valid ID.".to_owned())
        );
        body["statusPageId"] = json!(OTHER_ID);
        body["toEmail"] = json!("somebody.else@example.com");
        let read = PreviewRequest::read_test(&body);
        assert_eq!(read.map(|(_, page)| page), Ok(uuid(OTHER_ID)));
        // What is wrong with the request itself is said first.
        body["event"] = json!("IncidentCreated");
        body["statusPageId"] = json!(null);
        assert_eq!(
            PreviewRequest::read_test(&body),
            Err("incident must be an object.".to_owned())
        );
    }
}
