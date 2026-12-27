//! OneUptime's own text message, and its own Slack and Microsoft Teams message, about an event to
//! one subscriber, for a page that has no template of its own for them.

use super::event_on_page::EventOnPage;
use super::own_email::subject;
use super::SubscriberNotificationJobKind as Kind;
use crate::node_dates::friendly_server_date;
use ou_i18n::{isolate_value_for_reader, ServerTranslator};
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_notifications::telephony_config::write_sms_message;

const INCIDENT_IS_IN_STATE: &str = "Incident {{title}} on {{statusPageName}} is {{state}}.";
const MAINTENANCE_IS_IN_STATE: &str = "Maintenance {{title}} on {{statusPageName}} is {{state}}.";
const LINKS: &str = "Details: {{detailsUrl}}. Unsub: {{unsubscribeUrl}}";

/// The text message: what happened, then the links (`SubscriberMessageText.smsWithLinks`).
pub(super) fn own_sms(
    event: &EventOnPage<'_>,
    unsubscribe_url: &str,
    translator: &ServerTranslator,
) -> String {
    let payload = event.payload;
    let state = payload.told_state(translator);
    let sentences: &[&str] = match event.kind {
        Kind::IncidentCreated | Kind::EpisodeCreated if state.is_some() => &[INCIDENT_IS_IN_STATE],
        Kind::IncidentCreated | Kind::EpisodeCreated => {
            &["Incident {{title}} ({{severity}}) on {{statusPageName}}. Impact: {{resources}}."]
        }
        Kind::IncidentPostmortemPublished => &[
            "Postmortem: {{title}} ({{severity}}) on {{statusPageName}}. Impact: {{resources}}.",
        ],
        Kind::IncidentNoteCreated | Kind::EpisodeNoteCreated if state.is_some() => {
            &[INCIDENT_IS_IN_STATE, "A new note is posted."]
        }
        Kind::IncidentNoteCreated | Kind::EpisodeNoteCreated => &[
            "Incident update: {{title}} on {{statusPageName}}.",
            "A new note is posted.",
        ],
        Kind::IncidentNoteUpdated | Kind::EpisodeNoteUpdated => &[
            "Incident update: {{title}} on {{statusPageName}}.",
            "A note has been updated.",
        ],
        Kind::IncidentStateChanged | Kind::EpisodeStateChanged => &[INCIDENT_IS_IN_STATE],
        Kind::ScheduledMaintenanceCreated if event.affected.is_empty() => {
            &["Scheduled Maintenance: {{title}} on {{statusPageName}}."]
        }
        Kind::ScheduledMaintenanceCreated => {
            &["Scheduled Maintenance: {{title}} on {{statusPageName}}. Impact: {{resources}}."]
        }
        Kind::ScheduledMaintenanceNoteCreated if state.is_some() => &[MAINTENANCE_IS_IN_STATE],
        Kind::ScheduledMaintenanceNoteCreated => {
            &["Maintenance update: {{title}} on {{statusPageName}}."]
        }
        Kind::ScheduledMaintenanceNoteUpdated => {
            &["Maintenance note updated: {{title}} on {{statusPageName}}."]
        }
        Kind::ScheduledMaintenanceStateChanged => &[MAINTENANCE_IS_IN_STATE],
        Kind::AnnouncementCreated => &["Announcement {{title}} on {{statusPageName}}."],
        Kind::AnnouncementUpdated => &["Announcement updated: {{title}} on {{statusPageName}}."],
    };
    let values = [
        ("title", payload.title.as_str()),
        ("severity", &payload.severity("-", translator)),
        ("statusPageName", &event.page.name),
        ("resources", &event.affected.text),
        ("state", state.as_deref().unwrap_or_default()),
        ("detailsUrl", &event.details_url),
        ("unsubscribeUrl", unsubscribe_url),
    ];
    let mut text = String::new();
    for sentence in sentences.iter().chain([&LINKS]) {
        // Chinese and Japanese leave no space after their full stop: it brings its own.
        if !text.is_empty() && !text.ends_with('。') {
            text.push(' ');
        }
        text.push_str(&translator.translate_template(sentence, &values));
    }
    write_sms_message(&text)
}

/// The Slack and Microsoft Teams message, in Markdown: what happened on which page, the details,
/// what the team wrote about it, and the links. Names and titles read in it as they were typed.
pub(super) fn own_chat(
    event: &EventOnPage<'_>,
    unsubscribe_url: &str,
    translator: &ServerTranslator,
) -> MarkdownText {
    let payload = event.payload;
    let label = |words: &str| translator.translate_text(words);
    let mut details = Vec::new();
    let mut detail = |name: &str, value: &str| {
        let value = isolate_value_for_reader(translator.language(), value);
        details.push(FeedMarkdown::template(
            &["**", "** ", ""],
            &[(&label(name)).into(), (&value).into()],
        ));
    };
    if let (Kind::ScheduledMaintenanceCreated, Some(at)) = (event.kind, payload.starts_at) {
        let date = friendly_server_date(at, translator.language());
        detail("Scheduled Date:", &date);
    }
    if !event.affected.is_empty() {
        detail("Resources Affected:", &event.affected.text);
    }
    if payload.severity_name.is_some() {
        detail("Severity:", &payload.severity("", translator));
    }
    if let Some(state) = payload.told_state(translator) {
        detail("Status:", &state);
    }

    let heading = subject(event, true, translator);
    let heading = FeedMarkdown::template(
        &["## ", " — ", ""],
        &[(&event.page.name).into(), (&heading).into()],
    );
    let links = FeedMarkdown::template(
        &["[", "](", ") | [", "](", ")"],
        &[
            (&label("View Status Page")).into(),
            (&event.details_url).into(),
            (&label("Unsubscribe")).into(),
            unsubscribe_url.into(),
        ],
    );
    let lines = |lines: &[MarkdownText]| {
        let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::from).collect();
        FeedMarkdown::join(&lines, "\n")
    };
    let said = event.said().map(|said| said.markdown.trim());
    let blocks = [
        heading,
        lines(&details),
        FeedMarkdown::as_markdown(said.unwrap_or_default()),
        lines(&event.field_lines),
        links,
    ];
    let blocks: Vec<MarkdownArg<'_>> = blocks
        .iter()
        .filter(|block| !block.is_empty())
        .map(MarkdownArg::from)
        .collect();
    FeedMarkdown::join(&blocks, "\n\n")
}
