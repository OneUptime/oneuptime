//! OneUptime's own email about an event to one subscriber, for a page that has no template of its
//! own for it (`ou-notifications`, `templates/Subscriber*.hbs`).

use super::event_on_page::{EventOnPage, NO_SEVERITY};
use super::{Subject, SubscriberNotificationJobKind as Kind};
use ou_i18n::ServerTranslator;
use ou_notifications::email_color::template_variables;
use ou_notifications::email_preheader;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::subscriber_messages::SubscriberEmail;
use serde_json::{json, Map, Value};

/// The subject of the email about `event`. `is_page_template`: as a page's own template that
/// names none has it, and a chat message.
pub(super) fn subject(
    event: &EventOnPage<'_>,
    is_page_template: bool,
    translator: &ServerTranslator,
) -> String {
    let email = match event.kind {
        Kind::IncidentCreated | Kind::EpisodeCreated => SubscriberEmail::IncidentCreated,
        Kind::IncidentPostmortemPublished => SubscriberEmail::Postmortem,
        Kind::IncidentNoteCreated | Kind::EpisodeNoteCreated => SubscriberEmail::IncidentNote,
        Kind::IncidentNoteUpdated | Kind::EpisodeNoteUpdated => {
            SubscriberEmail::IncidentNoteUpdated
        }
        Kind::IncidentStateChanged | Kind::EpisodeStateChanged => SubscriberEmail::IncidentState,
        Kind::ScheduledMaintenanceCreated => SubscriberEmail::Maintenance,
        Kind::ScheduledMaintenanceNoteCreated => SubscriberEmail::MaintenanceNote,
        Kind::ScheduledMaintenanceNoteUpdated => SubscriberEmail::MaintenanceNoteUpdated,
        Kind::ScheduledMaintenanceStateChanged => SubscriberEmail::MaintenanceState,
        Kind::AnnouncementCreated => SubscriberEmail::Announcement,
        Kind::AnnouncementUpdated => SubscriberEmail::AnnouncementUpdated,
    };
    let title = match event.payload.title.as_str() {
        "" => event.page.name.as_str(),
        title => title,
    };
    let state = event.payload.new_state(translator);
    email.subject(title, state.as_deref(), is_page_template, translator)
}

/// The email about `event` for a subscriber who reads `translator`'s language.
pub(super) fn own_email(
    event: &EventOnPage<'_>,
    unsubscribe_url: &str,
    translator: &ServerTranslator,
) -> EmailEnvelope {
    let language = translator.language();
    EmailEnvelope {
        subject: subject(event, false, translator),
        is_subject_literal: true,
        template_type: Some(event.kind.meta().default_hbs_template.to_owned()),
        vars: values(event, unsubscribe_url, translator),
        body: None,
        language: (language != "en").then(|| language.to_owned()),
    }
}

/// What the email's template is filled with.
fn values(
    event: &EventOnPage<'_>,
    unsubscribe_url: &str,
    translator: &ServerTranslator,
) -> Map<String, Value> {
    let (payload, page) = (event.payload, event.page);
    let subject = match event.kind.subject() {
        Subject::Incident => "incident",
        Subject::Episode => "episode",
        Subject::Maintenance => "event",
        Subject::Announcement => "announcement",
    };
    let resources = event.resources(translator);
    let mut values = Map::new();
    let mut set = |name: &str, value: &str| {
        values.insert(name.to_owned(), json!(value));
    };
    let is_public = if page.is_public { "true" } else { "false" };
    let title = heading(event, translator);
    for (name, value) in [
        ("statusPageName", page.name.as_str()),
        ("statusPageUrl", &page.url),
        ("detailsUrl", &event.details_url),
        ("unsubscribeUrl", unsubscribe_url),
        ("logoUrl", &page.logo_url),
        ("isPublicStatusPage", is_public),
        ("subscriberEmailNotificationFooterText", &page.footer_text),
        ("preheader", &preheader(event, translator)),
        ("emailTitle", &title),
        ("resourcesAffected", &resources.html),
        ("scheduledAt", &event.starts_on_page(translator).html),
        (&format!("{subject}Title"), &payload.title),
        (&format!("{subject}Description"), &payload.description.html),
    ] {
        set(name, value);
    }
    if let Some(note) = &payload.note {
        set("note", &note.html);
    }
    if let Some(postmortem) = payload.postmortem_in(event.kind) {
        set("postmortemNote", &postmortem.html);
    }
    let mut set_colored = |name: &str, value: &str, color: Option<&str>| {
        let name = format!("{subject}{name}");
        for (name, color) in template_variables(&name, color) {
            set(&name, &color);
        }
        set(&name, value);
    };
    if matches!(event.kind.subject(), Subject::Incident | Subject::Episode) {
        let severity = payload.severity(NO_SEVERITY, translator);
        set_colored("Severity", &severity, payload.severity_color.as_deref());
    }
    // Of a note, only the state it was posted with: any other would read as news.
    if let Some(state) = payload.new_state(translator) {
        set_colored("State", &state, payload.state_color.as_deref());
    }
    if !event.field_rows.is_empty() {
        let rows = Value::Array(event.field_rows.clone());
        values.insert("customFieldRows".to_owned(), rows);
    }
    values
}

/// What stands above the email about a new state: "Incident on Checkout is Resolved".
fn heading(event: &EventOnPage<'_>, translator: &ServerTranslator) -> String {
    let state = event.payload.new_state(translator).unwrap_or_default();
    if event.affected.is_empty() {
        translator.translate_template("Incident is {{state}}", &[("state", &state)])
    } else {
        translator.translate_template(
            "Incident on {{resources}} is {{state}}",
            &[("resources", &event.affected.text), ("state", &state)],
        )
    }
}

/// The line an inbox shows after the subject: what the subject does not say.
fn preheader(event: &EventOnPage<'_>, translator: &ServerTranslator) -> String {
    let payload = event.payload;
    let state = payload.new_state(translator);
    let severity = matches!(event.kind.subject(), Subject::Incident | Subject::Episode)
        .then(|| payload.severity(NO_SEVERITY, translator));
    if event.kind.is_state_change() {
        return email_preheader::build([
            state.as_deref(),
            severity.as_deref(),
            Some(&payload.title),
            Some(&event.page.name),
        ]);
    }
    if event.kind == Kind::ScheduledMaintenanceCreated {
        return email_preheader::build([
            Some(payload.title.as_str()),
            Some(&event.starts_on_page(translator).text),
            Some(&payload.description.text),
            Some(&event.page.name),
        ]);
    }
    email_preheader::build([
        state.as_deref(),
        severity.as_deref(),
        Some(&event.affected.text),
        event.said().map(|said| said.text.as_str()),
        Some(&event.page.name),
    ])
}
