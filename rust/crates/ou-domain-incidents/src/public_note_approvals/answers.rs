//! Telling whoever sent a public note for approval how it was decided (Node's
//! `PublicNoteApprovalNotifications.tellSender`): that it is published, or who rejected it and why.

use super::asks::EVENT_DECIDED;
use super::waiting::{Note, Record};
use super::{AskError, PublicNoteAsks};
use ou_markdown::email::render_email_markdown;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::telephony_config::build_notification_sms;
use ou_workers::executors::public_note_notices::PublicNoteDecided;
use ou_workers::owed_notices::Telling;
use ou_workers::owner_words::OwnerPush;
use ou_workers::user_notifications::{NotificationChannelsScope, SendUserNotificationRequest};
use serde_json::{Map, Value};
use uuid::Uuid;

/// How a note was decided.
struct Answer<'a> {
    note: &'a Note,
    record: &'a Record,
    project_name: String,
    decided_by: String,
    /// None when it was approved.
    rejected_because: Option<&'a str>,
}

impl Answer<'_> {
    /// `buildApprovalDecidedMessage`: what `user_id`, who sent the note, is told on each channel.
    fn request(&self, user_id: Uuid) -> SendUserNotificationRequest {
        let Self {
            note, decided_by, ..
        } = self;
        let Record {
            label,
            title,
            notes_url,
        } = self.record;
        let on = if note.is_edit {
            format!("Your edit of a public note on {label}")
        } else {
            format!("Your public note on {label}")
        };
        let (decision, email_title) = match self.rejected_because {
            None => ("Approved", format!("Public note approved: {label}")),
            Some(_) => ("Rejected", format!("Public note rejected: {label}")),
        };
        let lead = match (self.rejected_because, note.is_edit) {
            (None, false) => {
                format!("{on} was approved by {decided_by} and is now published on status pages.")
            }
            (None, true) => {
                format!("{on} was approved by {decided_by}. Status pages now show the edited note.")
            }
            (Some(_), _) => format!("{on} was rejected by {decided_by}. It is not published. Change it and send it again from the Dashboard."),
        };
        let (sms, call, push_body) = match self.rejected_because {
            None => (
                format!("{on} was approved by {decided_by} and is published."),
                format!("{on} was approved and is published."),
                format!("Approved by {decided_by}. It is now published."),
            ),
            Some(reason) => (
                format!("{on} was rejected by {decided_by}. Reason: {reason}"),
                format!("{on} was rejected. To see why, go to the OneUptime Dashboard."),
                format!("Rejected by {decided_by}. {reason}"),
            ),
        };
        let mut vars: Map<String, Value> = [
            ("emailTitle", email_title.as_str()),
            ("leadSentence", &lead),
            ("recordTitle", title),
            ("recordLabel", label),
            ("decidedBy", decided_by),
            ("decision", decision),
            ("reason", self.rejected_because.unwrap_or_default()),
            ("projectName", &self.project_name),
            ("notesViewLink", notes_url),
            (
                "reasonSentence",
                "You sent this public note for approval. Change these emails in User Settings > Notification Settings.",
            ),
            ("note", &render_email_markdown(&note.text)),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_string(), Value::from(value)))
        .collect();
        OwnerPush::generic(&email_title, &push_body, Some(notes_url))
            .with_tag(format!("public-note-approval-decided-{}", note.id))
            .carry_data_in(&mut vars);
        SendUserNotificationRequest {
            project_id: note.project_id,
            user_id,
            event_type: EVENT_DECIDED.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: format!("{decision}: public note on {label} - {title}"),
                // A title is a person's text: never read as template syntax.
                is_subject_literal: true,
                template_type: Some("PublicNoteApprovalDecided.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: build_notification_sms(&sms),
            call_message: format!("This is a message from OneUptime. {call} Good bye."),
            push_title: email_title,
            push_body,
            push_url: Some(notes_url.clone()),
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: note.about(user_id),
        }
    }
}

impl PublicNoteAsks {
    /// Tells whoever sent a note how it was `decided`, if they may still read it. Of a rejected one
    /// that was sent for approval again since, they need not hear that it was rejected.
    pub(super) async fn answer(
        &self,
        decided: &PublicNoteDecided,
        telling: &mut Telling<'_>,
    ) -> Result<(), AskError> {
        let Some(now) = self.read_note(decided.kind, decided.note_id).await? else {
            return Ok(());
        };
        let is_of_this_round =
            (now.round.as_ref()).is_some_and(|round| round.submitted_at == decided.submitted_at);
        let is_so =
            decided.rejected_because.is_none() || (now.state.is_rejected() && is_of_this_round);
        if !is_so || !self.may_be_told(&now, decided.sender).await? {
            return Ok(());
        }
        let note = &Note {
            is_edit: decided.is_edit,
            text: decided.text.clone(),
            ..now
        };
        let record = self
            .read_record(note.kind, note.project_id, note.record_id)
            .await?;
        let Some(record) = record else {
            return Ok(());
        };
        let mut names = self
            .names_in_project(note.project_id, &[decided.decided_by])
            .await?;
        let answer = Answer {
            note,
            record: &record,
            project_name: self.project_name(note.project_id).await,
            decided_by: names
                .remove(&decided.decided_by)
                .unwrap_or_else(|| "An approver".to_string()),
            rejected_because: decided.rejected_because.as_deref(),
        };
        let request = answer.request(decided.sender);
        telling
            .tell_people(&self.0.notifications, vec![request], true)
            .await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::asks::tests::{note, record};
    use super::*;
    use ou_workers::owner_words::PUSH_TAG_VAR;

    const ANA: Uuid = Uuid::from_u128(8);

    fn answer(is_edit: bool, rejected_because: Option<&str>) -> SendUserNotificationRequest {
        let (note, record) = (note(is_edit), record());
        let answer = Answer {
            note: &note,
            record: &record,
            project_name: "Acme".to_string(),
            decided_by: "Bob".to_string(),
            rejected_because,
        };
        answer.request(ANA)
    }

    #[test]
    fn whoever_sent_a_note_is_told_that_it_is_published() {
        let request = answer(false, None);
        let vars = &request.email_envelope.vars;
        assert_eq!(
            request.email_envelope.subject,
            "Approved: public note on Incident INC-42 - Check*out is down"
        );
        assert_eq!(vars["emailTitle"], "Public note approved: Incident INC-42");
        assert_eq!(
            vars["leadSentence"],
            "Your public note on Incident INC-42 was approved by Bob and is now published on status pages."
        );
        assert_eq!([&vars["decision"], &vars["reason"]], ["Approved", ""]);
        assert_eq!(
            request.sms_message,
            build_notification_sms(
                "Your public note on Incident INC-42 was approved by Bob and is published."
            )
        );
        assert_eq!(
            request.call_message,
            "This is a message from OneUptime. Your public note on Incident INC-42 was approved and is published. Good bye."
        );
        assert_eq!(request.push_title, "Public note approved: Incident INC-42");
        assert_eq!(request.push_body, "Approved by Bob. It is now published.");
        assert_eq!(request.about.incident_id, Some(Uuid::from_u128(3)));

        assert_eq!(
            answer(true, None).email_envelope.vars["leadSentence"],
            "Your edit of a public note on Incident INC-42 was approved by Bob. Status pages now show the edited note."
        );
    }

    /// In a browser, how it was decided in the end takes the place of what was said before, and
    /// not that of another note's.
    #[test]
    fn what_became_of_a_note_is_shown_once_for_each_note() {
        let tag = format!("public-note-approval-decided-{}", note(false).id);
        for rejected_because in [None, Some("Say since when.")] {
            let vars = answer(false, rejected_because).email_envelope.vars;
            assert_eq!(vars[PUSH_TAG_VAR], tag);
        }
    }

    #[test]
    fn whoever_sent_a_note_is_told_who_rejected_it_and_why() {
        let request = answer(true, Some("Say since when."));
        let vars = &request.email_envelope.vars;
        assert_eq!(
            request.email_envelope.subject,
            "Rejected: public note on Incident INC-42 - Check*out is down"
        );
        assert_eq!(
            vars["leadSentence"],
            "Your edit of a public note on Incident INC-42 was rejected by Bob. It is not published. Change it and send it again from the Dashboard."
        );
        assert_eq!(
            [&vars["decision"], &vars["decidedBy"], &vars["reason"]],
            ["Rejected", "Bob", "Say since when."]
        );
        assert_eq!(
            request.sms_message,
            build_notification_sms(
                "Your edit of a public note on Incident INC-42 was rejected by Bob. Reason: Say since when."
            )
        );
        assert_eq!(
            request.call_message,
            "This is a message from OneUptime. Your edit of a public note on Incident INC-42 was rejected. To see why, go to the OneUptime Dashboard. Good bye."
        );
        assert_eq!(request.push_body, "Rejected by Bob. Say since when.");
    }
}
