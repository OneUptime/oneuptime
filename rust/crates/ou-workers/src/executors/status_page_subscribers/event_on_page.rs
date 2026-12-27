//! One event on one status page, as the messages about it tell it, and what the placeholders of
//! the page's own templates stand for.

use super::{EventNotificationPayload, LoadedStatusPage, Subject, SubscriberNotificationJobKind};
use crate::executors::incident_custom_fields::{dates_on_page, in_lines};
use crate::node_dates::friendly_server_date;
use chrono::{DateTime, Utc};
use ou_i18n::ServerTranslator;
use ou_markdown::escape::MarkdownText;
use ou_markdown::SafeHtml;
use ou_notifications::subscriber_messages::{
    subscriber_email_footer, MessageValue, ResourcesInWords, TemplateValues,
};
use serde_json::Value;

/// What a message says for a severity when there is none.
pub(super) const NO_SEVERITY: &str = " - ";

#[derive(Debug)]
pub(super) struct EventOnPage<'a> {
    pub(super) kind: SubscriberNotificationJobKind,
    pub(super) payload: &'a EventNotificationPayload,
    pub(super) page: &'a LoadedStatusPage,
    /// The page's resources that the event affects.
    pub(super) affected: &'a ResourcesInWords,
    pub(super) details_url: String,
    /// The incident's custom fields that OneUptime's own messages carry: the rows of an email,
    /// and the lines of a chat message.
    pub(super) field_rows: Vec<Value>,
    pub(super) field_lines: Vec<MarkdownText>,
}

impl<'a> EventOnPage<'a> {
    pub(super) fn new(
        kind: SubscriberNotificationJobKind,
        payload: &'a EventNotificationPayload,
        page: &'a LoadedStatusPage,
        affected: &'a ResourcesInWords,
    ) -> Self {
        let fields = &payload.incident_custom_fields;
        Self {
            kind,
            payload,
            page,
            affected,
            details_url: format!("{}{}", page.url, payload.details_path),
            field_rows: fields.email_rows(&page.subscriber_timezones),
            field_lines: fields.markdown_lines(&page.subscriber_timezones),
        }
    }

    /// The affected resources as an email and a page's template name them: "None" where the
    /// message tells of an incident's new state.
    pub(super) fn resources(&self, translator: &ServerTranslator) -> MessageValue {
        let is_incident = matches!(self.kind.subject(), Subject::Incident | Subject::Episode);
        if self.affected.is_empty() && self.kind.is_state_change() && is_incident {
            MessageValue::of_words(&translator.translate_text("None"))
        } else {
            self.affected.in_template()
        }
    }

    /// What the team wrote that the message is about: a postmortem, a note, or what the event is
    /// described as. A new state is told on its own.
    pub(super) fn said(&self) -> Option<&MessageValue> {
        if self.kind.is_state_change() {
            return None;
        }
        let payload = self.payload;
        let said = payload.postmortem_in(self.kind).or(payload.note.as_ref());
        Some(said.unwrap_or(&payload.description))
    }

    /// When it starts, in each of the page's time zones.
    pub(super) fn starts_on_page(&self, translator: &ServerTranslator) -> MessageValue {
        let at = self.payload.starts_at;
        let dates = at.map(|at| {
            let timezones = &self.page.subscriber_timezones;
            dates_on_page(at, timezones, translator.language())
        });
        in_lines(&dates.unwrap_or_default())
    }

    /// What the placeholders of the page's own templates stand for, one text for all of its
    /// subscribers, so in the page's language: the names its event offers a template
    /// (`SubscriberNotificationTemplateVariables.ts`), and no other.
    pub(super) fn template_values(&self, affected_status_pages: &str) -> TemplateValues {
        use SubscriberNotificationJobKind as Kind;
        let translator = ServerTranslator::for_reader(Some(&self.page.default_language));
        let payload = self.payload;
        let words = MessageValue::of_words;
        let date = |at: Option<DateTime<Utc>>| {
            let date = at.map(|at| friendly_server_date(at, translator.language()));
            words(&date.unwrap_or_default())
        };
        // Of its note or its description the one it does not offer is never read below.
        let note = || payload.note.clone().unwrap_or_default();
        let state = || words(&payload.state(&translator));

        let mut values = TemplateValues::default();
        values.set("statusPageName", words(&self.page.name));
        values.set("statusPageUrl", MessageValue::of_address(&self.page.url));
        values.set("detailsUrl", MessageValue::of_address(&self.details_url));
        values.set("resourcesAffected", self.resources(&translator));
        let subject = match self.kind.subject() {
            Subject::Incident => "incident",
            Subject::Episode => "episode",
            Subject::Maintenance => "scheduledMaintenance",
            Subject::Announcement => "announcement",
        };
        values.set(format!("{subject}Title"), words(&payload.title));
        if matches!(self.kind.subject(), Subject::Incident | Subject::Episode) {
            let severity = payload.severity(NO_SEVERITY, &translator);
            values.set(format!("{subject}Severity"), words(&severity));
        }
        if self.kind.subject() == Subject::Incident {
            values.set("incidentLabels", words(&payload.incident_labels.join(", ")));
            values.set("affectedStatusPages", words(affected_status_pages));
            payload.incident_custom_fields.set_in(
                &mut values,
                &self.page.subscriber_timezones,
                &translator,
            );
        }

        let is_described = !matches!(
            self.kind,
            Kind::IncidentNoteCreated
                | Kind::IncidentNoteUpdated
                | Kind::IncidentPostmortemPublished
                | Kind::EpisodeNoteCreated
                | Kind::EpisodeNoteUpdated
                | Kind::EpisodeStateChanged
        );
        if is_described {
            values.set(format!("{subject}Description"), payload.description.clone());
        }
        match self.kind {
            Kind::IncidentNoteCreated
            | Kind::IncidentNoteUpdated
            | Kind::ScheduledMaintenanceNoteCreated
            | Kind::ScheduledMaintenanceNoteUpdated => {
                values.set("note", note());
                values.set("postedAt", date(payload.posted_at));
                values.set(format!("{subject}State"), state());
            }
            Kind::EpisodeNoteCreated | Kind::EpisodeNoteUpdated => values.set("note", note()),
            Kind::IncidentStateChanged | Kind::EpisodeStateChanged => {
                values.set(format!("{subject}State"), state());
            }
            Kind::ScheduledMaintenanceStateChanged => {
                values.set("scheduledMaintenanceState", state());
                values.set("scheduledAt", date(payload.starts_at));
            }
            Kind::ScheduledMaintenanceCreated => {
                values.set("scheduledStartTime", date(payload.starts_at));
                values.set("scheduledEndTime", date(payload.ends_at));
                // What Node's email of this event also fills in, though no list names it.
                values.set("scheduledAt", self.starts_on_page(&translator));
                values.set("eventTitle", words(&payload.title));
                values.set("eventDescription", payload.description.clone());
                values.set("logoUrl", MessageValue::of_address(&self.page.logo_url));
                let is_public = if self.page.is_public { "true" } else { "false" };
                values.set("isPublicStatusPage", words(is_public));
                let footer_text =
                    subscriber_email_footer(self.page.footer_text.as_deref(), &translator);
                let footer = SafeHtml::new().text_with_links(&footer_text);
                let footer = MessageValue {
                    html: footer.into_string(),
                    ..words(&footer_text)
                };
                values.set("subscriberEmailNotificationFooterText", footer);
            }
            Kind::IncidentPostmortemPublished => {
                let postmortem = payload.postmortem_in(self.kind);
                values.set("postmortemNote", postmortem.cloned().unwrap_or_default());
            }
            Kind::IncidentCreated
            | Kind::EpisodeCreated
            | Kind::AnnouncementCreated
            | Kind::AnnouncementUpdated => {}
        }
        values
    }
}
