//! Asking the people the step a public note waits for asks to approve it (Node's
//! `PublicNoteApprovalNotifications.askApprovers` and `WorkspacePublicNoteApproval.getAskMessage`).
//!
//! Each of them is told as their notification settings say: by email and push unless they chose
//! otherwise. In Slack, Microsoft Teams and Mattermost they get the note itself with Approve and
//! Reject on it; without a key to sign those with, the note and a link to it.

use super::requests::{AskedBy, RequestKey};
use super::waiting::{Note, Record};
use super::{AskError, Because, PublicNoteAsks};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_db_pg::{find_table, DbError};
use ou_markdown::email::render_email_markdown;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::cloud_cost_report::is_project_member;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::installation_brand;
use ou_notifications::public_note_approval::{
    encode_public_note_approval_value, public_note_text_digest, PublicNoteApprovalValue,
    PublicNoteKind, APPROVE_PUBLIC_NOTE, VIEW_REJECT_PUBLIC_NOTE,
};
use ou_notifications::remediation_approval::OPEN_IN_ONEUPTIME;
use ou_notifications::telephony_config::build_notification_sms;
use ou_notifications::workspace_bot_posts::{
    markdown_of, slack_blocks_of, teams_card_of, PostBlock, PostButton,
};
use ou_workers::owner_words::OwnerPush;
use ou_workers::user_notifications::{
    NotificationAbout, NotificationChannelsScope, SendUserNotificationRequest,
    UserNotificationDeliveryOptions, WorkspaceDirectMessageBlocks,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// `NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION`: an approver's.
const EVENT_REQUESTED: &str = "Send notification when a public note is waiting for my approval";

/// `NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_DECIDED_NOTIFICATION`: that of whoever
/// sent the note.
pub(super) const EVENT_DECIDED: &str =
    "Send notification when a public note I sent for approval is approved or rejected";

/// What an approval message's link to the note says.
fn view_in_product() -> String {
    format!("View in {}", installation_brand().name())
}

/// The button that opens the record's public notes.
pub(super) fn link_button(notes_url: &str) -> PostButton {
    PostButton {
        title: view_in_product(),
        action_id: OPEN_IN_ONEUPTIME.to_string(),
        value: String::new(),
        url: Some(notes_url.to_string()),
        is_primary: false,
    }
}

/// What everyone the step asks is told of the note.
struct Ask<'a> {
    note: &'a Note,
    record: &'a Record,
    project_name: String,
    /// Who sent it for approval; none for OneUptime, or an API key.
    sent_by: Option<String>,
    step_label: String,
}

/// The message in a chat, and what its buttons carry.
struct ChatAsk {
    value: PublicNoteApprovalValue,
    blocks: Vec<PostBlock>,
    /// The line its notification shows.
    text: String,
}

impl Ask<'_> {
    /// `buildApprovalRequestedMessage`: what `user_id` is told, on each channel. `is_named` tells
    /// somebody the step names from somebody on a team it names.
    fn request(
        &self,
        user_id: Uuid,
        is_named: bool,
        channels: NotificationChannelsScope,
        chat: Option<&ChatAsk>,
    ) -> SendUserNotificationRequest {
        let Self { note, record, .. } = self;
        let Record {
            label,
            title,
            notes_url,
        } = record;
        let what = if note.is_edit {
            "An edit of a public note"
        } else {
            "A public note"
        };
        let mut vars = Map::new();
        for (name, value) in [
            (
                "emailTitle",
                format!("Approval needed: public note on {label}"),
            ),
            (
                "leadSentence",
                format!("{what} on {label} is waiting for your approval. It is not on status pages and no subscriber is told about it until it is approved."),
            ),
            ("recordTitle", title.clone()),
            ("recordLabel", label.clone()),
            (
                "sentBy",
                self.sent_by
                    .clone()
                    .unwrap_or_else(|| "OneUptime".to_string()),
            ),
            ("stepLabel", self.step_label.clone()),
            ("projectName", self.project_name.clone()),
            ("notesViewLink", notes_url.clone()),
            (
                "reasonSentence",
                if is_named {
                    "You approve public notes for this step. Change these emails in User Settings > Notification Settings."
                } else {
                    "You are on a team that approves public notes for this step. Change these emails in User Settings > Notification Settings."
                }
                .to_string(),
            ),
            ("note", render_email_markdown(&note.text)),
        ] {
            vars.insert(name.to_string(), Value::String(value));
        }
        let subject = format!("Approval needed: public note on {label} - {title}");
        let push_title = format!("Approval needed: {label}");
        let push_body = format!("{what} on {label} ({title}) is waiting for your approval.");
        // Where a message has no buttons, the note is a link away.
        let mut without_buttons = match chat {
            Some(chat) => chat.blocks.clone(),
            None => vec![PostBlock::Markdown(
                FeedMarkdown::builder()
                    .lit("🔔 **")
                    .text(&subject)
                    .lit("**\n\n")
                    .text(&push_body)
                    .build()
                    .into_string(),
            )],
        };
        without_buttons.push(PostBlock::LinkButton {
            title: view_in_product(),
            action_id: OPEN_IN_ONEUPTIME.to_string(),
            url: notes_url.clone(),
        });
        OwnerPush::generic(&push_title, &push_body, Some(notes_url))
            .with_tag("public-note-approval-requested")
            .with_require_interaction(true)
            .carry_data_in(&mut vars);
        SendUserNotificationRequest {
            project_id: note.project_id,
            user_id,
            event_type: EVENT_REQUESTED.to_string(),
            channels,
            email_envelope: EmailEnvelope {
                subject,
                // A title is a person's text: never read as template syntax.
                is_subject_literal: true,
                template_type: Some("PublicNoteApprovalRequested.hbs".to_string()),
                vars,
                body: None,
                language: None,
            },
            sms_message: build_notification_sms(&format!(
                "Approval needed: {} on {label} ({title}) waits for you.",
                what.to_lowercase()
            )),
            call_message: format!("This is a message from OneUptime. {what} on {label}, {title}, is waiting for your approval. To approve or reject it, go to the OneUptime Dashboard. To change these calls go to User Settings in the OneUptime Dashboard. Good bye."),
            push_title,
            push_body,
            push_url: Some(notes_url.clone()),
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: Some(markdown_of(&without_buttons)),
            about: note.about(user_id),
        }
    }

    /// `WorkspacePublicNoteApproval.getAskMessage`: the note on its record, who sent it, whom it
    /// waits for, what approving it does, and its buttons, which carry `signed` - `value`, as
    /// this installation signed it.
    fn in_chat(
        &self,
        value: PublicNoteApprovalValue,
        signed: &str,
        waiting_for: &MarkdownText,
    ) -> ChatAsk {
        let Record {
            label,
            title,
            notes_url,
        } = self.record;
        let what = if value.is_edit {
            "edit of a public note"
        } else {
            "public note"
        };
        let record = FeedMarkdown::link(MarkdownArg::Text(label), notes_url);
        let headline = FeedMarkdown::builder()
            .lit("📝 **Approval needed: ")
            .text(what)
            .lit(" on ")
            .markdown(&record);
        let headline = if title.is_empty() {
            headline.lit("**")
        } else {
            headline.lit(" - ").text(title).lit("**")
        }
        .build();
        let sent_and_waiting = match &self.sent_by {
            Some(name) => FeedMarkdown::builder()
                .lit("**")
                .text(name)
                .lit("** sent it for approval. ")
                .markdown(waiting_for)
                .build(),
            None => waiting_for.clone(),
        };
        let until_then = FeedMarkdown::as_markdown(if value.is_edit {
            "Status pages keep showing the note as it was approved until the edit is approved."
        } else {
            "It is not on status pages and no subscriber is told about it until it is approved."
        });
        let intro = FeedMarkdown::join(
            &[
                MarkdownArg::Markdown(&headline),
                MarkdownArg::Markdown(&sent_and_waiting),
                MarkdownArg::Markdown(&until_then),
            ],
            "\n\n",
        );
        let on_approve = match (value.is_final, value.is_edit) {
            (false, _) => "Once you approve it, it waits for the next approval step before it is published.",
            (true, true) => "Once you approve it, status pages will show the edited note right away.",
            (true, false) => "Once you approve it, it will be published on status pages right away, and subscribers will be told about it if the note says to notify them.",
        };
        let decide = |title: &str, action_id: &str, is_primary: bool| PostButton {
            title: title.to_string(),
            action_id: action_id.to_string(),
            value: signed.to_string(),
            url: None,
            is_primary,
        };
        // The note is a piece of its own: too long for a chat, it is cut there, and the lines
        // around it and the buttons stay whole.
        let note = FeedMarkdown::as_chat_markdown(&self.note.text).into_string();
        let mut blocks = vec![PostBlock::Markdown(intro.into_string())];
        if !note.trim().is_empty() {
            blocks.push(PostBlock::Markdown(note));
        }
        blocks.push(PostBlock::Markdown(on_approve.to_string()));
        blocks.push(PostBlock::Buttons(vec![
            decide(
                if value.is_final {
                    "Approve and publish"
                } else {
                    "Approve"
                },
                APPROVE_PUBLIC_NOTE,
                true,
            ),
            decide("Reject", VIEW_REJECT_PUBLIC_NOTE, false),
            link_button(notes_url),
        ]));
        let text = if title.is_empty() {
            format!("Approval needed: {what} on {label}")
        } else {
            format!("Approval needed: {what} on {label} - {title}")
        };
        ChatAsk {
            value,
            blocks,
            text,
        }
    }
}

impl Note {
    /// What a message about it to `user_id` is kept as being about.
    pub(super) fn about(&self, user_id: Uuid) -> NotificationAbout {
        let record = |kind: PublicNoteKind| (self.kind == kind).then_some(self.record_id);
        NotificationAbout {
            project_id: Some(self.project_id),
            user_id: Some(user_id),
            incident_id: record(PublicNoteKind::Incident),
            incident_episode_id: record(PublicNoteKind::IncidentEpisode),
            scheduled_maintenance_id: record(PublicNoteKind::ScheduledMaintenance),
            ..NotificationAbout::default()
        }
    }
}

impl AskedBy {
    /// The channels a person is asked by; none when there is nothing left to ask them by
    /// (`PublicNoteApprovalNotifications.getChannels`).
    fn channels(self) -> Option<NotificationChannelsScope> {
        match (self.notifications, self.chat) {
            (true, true) => Some(NotificationChannelsScope::All),
            (true, false) => Some(NotificationChannelsScope::AllButChat),
            (false, true) => Some(NotificationChannelsScope::ChatOnly),
            (false, false) => None,
        }
    }
}

impl PublicNoteAsks {
    /// Asks whoever the step `note` waits for asks, each only by what nobody asked them by about
    /// that step of this round yet. One person who cannot be asked keeps nobody else from it.
    pub(super) async fn ask(&self, note: &Note, because: Because) -> Result<(), AskError> {
        let (Some(round), Some(waiting)) = (&note.round, &note.waiting) else {
            return Ok(());
        };
        let (Some(position), Some(step)) = (waiting.position, waiting.step()) else {
            return Ok(());
        };
        let key = RequestKey {
            kind: note.kind,
            project_id: note.project_id,
            note_id: note.id,
            submitted_at: &round.submitted_at,
            step_id: &step.id,
            is_final: position.is_final,
            is_asked_again: position.is_asked_again,
        };
        let people = self.still_to_ask(&key, &waiting.people, because).await;
        if people.is_empty() {
            return Ok(());
        }
        let Some(record) = self
            .read_record(note.kind, note.project_id, note.record_id)
            .await?
        else {
            return Ok(());
        };
        let sent_by = match round.submitted_by_user_id {
            Some(id) => Some(
                self.names_in_project(note.project_id, &[id])
                    .await?
                    .remove(&id)
                    .unwrap_or_else(|| "A member of your team".to_string()),
            ),
            None => None,
        };
        let ask = Ask {
            note,
            record: &record,
            project_name: self.project_name(note.project_id).await,
            sent_by,
            step_label: waiting.step_label(),
        };
        let chat = match self.signed(PublicNoteApprovalValue {
            kind: note.kind,
            project_id: note.project_id,
            record_id: note.record_id,
            note_id: note.id,
            submitted_at: round.submitted_at.clone(),
            step_id: step.id.clone(),
            is_final: position.is_final,
            is_edit: note.is_edit,
            text_digest: public_note_text_digest(&note.text),
        }) {
            Some((value, signed)) => match self.waiting_for(note.project_id, waiting).await {
                Ok(waiting_for) => Some(ask.in_chat(value, &signed, &waiting_for)),
                Err(error) => {
                    tracing::error!(project_id = %note.project_id, note_id = %note.id, %error, "Public note approval: could not name a step for its chat buttons, so its approvers are asked without them");
                    None
                }
            },
            None => None,
        };
        for user_id in people {
            let is_named = step.user_ids.contains(&user_id);
            if let Err(error) = self
                .ask_one(&ask, chat.as_ref(), &key, user_id, is_named, because)
                .await
            {
                tracing::error!(project_id = %note.project_id, note_id = %note.id, %user_id, %error, "Public note approval: could not ask somebody to approve a public note");
            }
        }
        Ok(())
    }

    /// `people` less those `key` asked by everything already. When that cannot be read, a step's
    /// own ask leaves nobody out - a note must not wait for nobody - and one that follows a
    /// change of who approves asks nobody, so as not to ask them twice.
    async fn still_to_ask(
        &self,
        key: &RequestKey<'_>,
        people: &[Uuid],
        because: Because,
    ) -> Vec<Uuid> {
        if people.is_empty() {
            return Vec::new();
        }
        match (self.read_asked(key).await, because) {
            (Ok(asked), _) => people
                .iter()
                .filter(|id| asked.get(id) != Some(&AskedBy::EVERYTHING))
                .copied()
                .collect(),
            (Err(error), Because::ApproversChanged) => {
                tracing::error!(project_id = %key.project_id, note_id = %key.note_id, %error, "Public note approval: could not read who was asked about a public note's step, so nobody new was asked");
                Vec::new()
            }
            (Err(error), Because::ItWasWritten) => {
                tracing::error!(project_id = %key.project_id, note_id = %key.note_id, %error, "Public note approval: could not read who was asked about a public note's step; its approvers are asked anyway");
                people.to_vec()
            }
        }
    }

    /// Asks one person, unless they may not read the note, were asked already, or the note's
    /// approval changed since it was read.
    async fn ask_one(
        &self,
        ask: &Ask<'_>,
        chat: Option<&ChatAsk>,
        key: &RequestKey<'_>,
        user_id: Uuid,
        is_named: bool,
        because: Because,
    ) -> Result<(), AskError> {
        if !self.may_be_told(ask.note, user_id).await? {
            return Ok(());
        }
        let claimed = match (self.claim(key, user_id, &ask.note.columns).await, because) {
            (Ok(claimed), _) => claimed,
            // Whether they were asked cannot be told: as in `still_to_ask`.
            (Err(error), Because::ApproversChanged) => return Err(error.into()),
            (Err(error), Because::ItWasWritten) => {
                tracing::error!(project_id = %key.project_id, note_id = %key.note_id, %user_id, %error, "Public note approval: could not record that somebody is asked to approve; they are asked anyway");
                AskedBy::EVERYTHING
            }
        };
        let Some(channels) = claimed.channels() else {
            return Ok(());
        };
        // Under which the sender keeps where the message landed, for this ask alone.
        let message_key = format!("PublicNoteApproval:{}", Uuid::new_v4());
        let request = ask.request(user_id, is_named, channels, chat);
        let options = UserNotificationDeliveryOptions {
            workspace_dm_blocks: chat.map(|chat| self.as_sent(chat, &message_key)),
            ..UserNotificationDeliveryOptions::default()
        };
        if let Err(error) = self.send(&request, &options).await {
            // Not asked: the next ask of the step asks them.
            self.release(key, user_id, claimed).await;
            return Err(error.into());
        }
        if let Some(chat) = chat {
            self.keep_sent(&chat.value, user_id, &message_key).await;
        }
        Ok(())
    }

    /// Sends `request`, to somebody who has their settings for these events first: a member who
    /// joined before the events existed has none yet
    /// (`UserNotificationSettingService.addPublicNoteApprovalNotificationSettings`).
    pub(super) async fn send(
        &self,
        request: &SendUserNotificationRequest,
        options: &UserNotificationDeliveryOptions,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting"
                   ("projectId", "userId", "eventType", "alertByEmail", "alertByPush", "version")
               SELECT $1, $2, event."type", TRUE, event."isPushOn", 1
               FROM (VALUES ($3::text, TRUE), ($4::text, FALSE)) AS event("type", "isPushOn")
               WHERE NOT EXISTS (
                   SELECT 1 FROM "UserNotificationSetting" setting
                   WHERE setting."projectId" = $1 AND setting."userId" = $2
                     AND setting."eventType" = event."type" AND setting."deletedAt" IS NULL)"#,
        )
        .bind(request.project_id)
        .bind(request.user_id)
        .bind(EVENT_REQUESTED)
        .bind(EVENT_DECIDED)
        .execute(&self.0.pool)
        .await?;
        self.0
            .notifications
            .send_user_notification_with_options(request, options)
            .await?;
        Ok(())
    }

    /// A member of the project who can read the note: a notification is the note in another
    /// place.
    pub(super) async fn may_be_told(&self, note: &Note, user_id: Uuid) -> Result<bool, AskError> {
        let (user, project) = (user_id.to_string(), note.project_id.to_string());
        let mut props = props_of_person_in_project(&self.0.pool, &user, &project).await?;
        if !is_project_member(&props, &project) {
            return Ok(false);
        }
        let teams: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "teamId" FROM "TeamMember"
               WHERE "userId" = $1 AND "projectId" = $2 AND "hasAcceptedInvitation" = true
                 AND "deletedAt" IS NULL AND "teamId" IS NOT NULL"#,
        )
        .bind(user_id)
        .bind(note.project_id)
        .fetch_all(&self.0.pool)
        .await?;
        props.user_team_ids = teams.iter().map(Uuid::to_string).collect();
        let name = note.kind.note_table();
        let table = find_table(name)
            .ok_or_else(|| DbError::Database(format!("No table is named {name}.")))?;
        let select = Map::from_iter([("_id".to_string(), json!(true))]);
        match self
            .0
            .service
            .find_one_by_id(table, note.id, Some(&select), &props)
            .await
        {
            Ok(found) => Ok(found.is_some()),
            Err(DbError::NotAuthorized(_) | DbError::Forbidden(_) | DbError::NotFound(_)) => {
                Ok(false)
            }
            Err(error) => Err(error.into()),
        }
    }

    /// `chat` as each workspace takes it, kept where it lands under `message_key`.
    fn as_sent(&self, chat: &ChatAsk, message_key: &str) -> WorkspaceDirectMessageBlocks {
        let key = self.0.token_signing_key.read();
        WorkspaceDirectMessageBlocks {
            slack_blocks: slack_blocks_of(&chat.blocks),
            teams_card: teams_card_of(&chat.blocks),
            mattermost: key.as_deref().map(|key| {
                let blocks = chat.blocks.clone();
                self.0
                    .posts
                    .mattermost_direct_message(blocks, &chat.text, key)
            }),
            notification_text: chat.text.clone(),
            live_message_key: Some(message_key.to_string()),
            content_hash: Some(chat.value.text_digest.clone()),
            language: None,
        }
    }

    /// `value`, and what a button carries for it; none without a key to sign it with.
    fn signed(&self, value: PublicNoteApprovalValue) -> Option<(PublicNoteApprovalValue, String)> {
        let signed = {
            let key = self.0.token_signing_key.read();
            encode_public_note_approval_value(&value, key.as_deref()?)
        };
        Some((value, signed))
    }

    pub(super) async fn project_name(&self, project_id: Uuid) -> String {
        sqlx::query_scalar::<_, Option<String>>(r#"SELECT "name" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_optional(&self.0.pool)
            .await
            .ok()
            .flatten()
            .flatten()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "your project".to_string())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::waiting::{ApprovalColumns, NoteState};
    use super::*;

    const ALEX: Uuid = Uuid::from_u128(9);

    pub(in super::super) fn note(is_edit: bool) -> Note {
        Note {
            kind: PublicNoteKind::Incident,
            id: Uuid::from_u128(1),
            project_id: Uuid::from_u128(2),
            record_id: Uuid::from_u128(3),
            state: if is_edit {
                NoteState::EditWaitingForApproval
            } else {
                NoteState::WaitingForApproval
            },
            is_edit,
            text: "Checkout is **slow**.".to_string(),
            pending: None,
            version: None,
            created_by_user_id: None,
            round: None,
            waiting: None,
            columns: ApprovalColumns::default(),
        }
    }

    pub(in super::super) fn record() -> Record {
        Record {
            label: "Incident INC-42".to_string(),
            title: "Check*out is down".to_string(),
            notes_url: "https://app.example.com/i/3/public-notes".to_string(),
        }
    }

    fn ask<'a>(note: &'a Note, record: &'a Record, sent_by: Option<&str>) -> Ask<'a> {
        Ask {
            note,
            record,
            project_name: "Acme".to_string(),
            sent_by: sent_by.map(str::to_string),
            step_label: "Step 1 of 2 (Support)".to_string(),
        }
    }

    fn value(is_final: bool, is_edit: bool) -> PublicNoteApprovalValue {
        PublicNoteApprovalValue {
            kind: PublicNoteKind::Incident,
            project_id: Uuid::from_u128(2),
            record_id: Uuid::from_u128(3),
            note_id: Uuid::from_u128(1),
            submitted_at: "2026-06-01T10:00:00.000Z".to_string(),
            step_id: "1".to_string(),
            is_final,
            is_edit,
            text_digest: public_note_text_digest("Checkout is **slow**."),
        }
    }

    #[test]
    fn an_approver_is_told_which_note_waits_and_why_they_are_asked() {
        let (new, record) = (note(false), record());
        let request = ask(&new, &record, Some("Ana")).request(
            ALEX,
            true,
            NotificationChannelsScope::All,
            None,
        );
        assert_eq!(
            request.email_envelope.subject,
            "Approval needed: public note on Incident INC-42 - Check*out is down"
        );
        let said = |name: &str| {
            request.email_envelope.vars[name]
                .as_str()
                .unwrap_or_default()
                .to_string()
        };
        assert_eq!(
            said("leadSentence"),
            "A public note on Incident INC-42 is waiting for your approval. It is not on status pages and no subscriber is told about it until it is approved."
        );
        assert_eq!(said("sentBy"), "Ana");
        assert_eq!(
            said("reasonSentence"),
            "You approve public notes for this step. Change these emails in User Settings > Notification Settings."
        );
        assert!(said("note").contains("<strong>slow</strong>"));
        assert_eq!(
            request.sms_message,
            build_notification_sms(
                "Approval needed: a public note on Incident INC-42 (Check*out is down) waits for you."
            )
        );
        assert_eq!(request.push_title, "Approval needed: Incident INC-42");
        assert_eq!(
            request.push_url.as_deref(),
            Some("https://app.example.com/i/3/public-notes")
        );
        assert_eq!(request.about.incident_id, Some(Uuid::from_u128(3)));
        assert_eq!(request.about.scheduled_maintenance_id, None);
        assert_eq!(
            request.workspace_markdown.as_deref(),
            Some("🔔 **Approval needed: public note on Incident INC-42 - Check\\*out is down**\n\nA public note on Incident INC-42 (Check\\*out is down) is waiting for your approval.\n\n[View in OneUptime](https://app.example.com/i/3/public-notes)")
        );

        // Of an edit nobody sent, to somebody on a team the step names.
        let edit = note(true);
        let request = ask(&edit, &record, None).request(
            ALEX,
            false,
            NotificationChannelsScope::ChatOnly,
            None,
        );
        let vars = &request.email_envelope.vars;
        assert_eq!(vars["sentBy"], json!("OneUptime"));
        assert_eq!(
            vars["reasonSentence"],
            json!("You are on a team that approves public notes for this step. Change these emails in User Settings > Notification Settings.")
        );
        assert_eq!(
            request.push_body,
            "An edit of a public note on Incident INC-42 (Check*out is down) is waiting for your approval."
        );
    }

    #[test]
    fn the_message_in_a_chat_shows_the_note_and_what_approving_it_does() -> Result<(), String> {
        let (new, record) = (note(false), record());
        let waits = FeedMarkdown::as_markdown("It waits for step 1 of 2 (Support): Bob.");
        let chat = ask(&new, &record, Some("A*na")).in_chat(value(false, false), "signed", &waits);
        let [PostBlock::Markdown(intro), PostBlock::Markdown(text), PostBlock::Markdown(then), PostBlock::Buttons(buttons)] =
            chat.blocks.as_slice()
        else {
            return Err(format!("{:?}", chat.blocks));
        };
        assert_eq!(
            intro,
            "📝 **Approval needed: public note on [Incident INC-42](https://app.example.com/i/3/public-notes) - Check\\*out is down**\n\n**A\\*na** sent it for approval. It waits for step 1 of 2 (Support): Bob.\n\nIt is not on status pages and no subscriber is told about it until it is approved."
        );
        assert_eq!(text, "Checkout is **slow**.");
        assert_eq!(
            then,
            "Once you approve it, it waits for the next approval step before it is published."
        );
        let said: Vec<(&str, &str, &str, bool)> = buttons
            .iter()
            .map(|button| {
                (
                    button.title.as_str(),
                    button.action_id.as_str(),
                    button.value.as_str(),
                    button.is_primary,
                )
            })
            .collect();
        assert_eq!(
            said,
            [
                ("Approve", "ApprovePublicNote", "signed", true),
                ("Reject", "ViewRejectPublicNote", "signed", false),
                ("View in OneUptime", "OpenInOneUptime", "", false),
            ]
        );
        assert_eq!(
            chat.text,
            "Approval needed: public note on Incident INC-42 - Check*out is down"
        );

        // Where a message has no buttons, the note is a link away.
        let request = ask(&new, &record, Some("Ana")).request(
            ALEX,
            true,
            NotificationChannelsScope::All,
            Some(&chat),
        );
        assert!(request
            .workspace_markdown
            .unwrap_or_default()
            .ends_with("[View in OneUptime](https://app.example.com/i/3/public-notes)"));

        // An installation that goes by a name of its own is named by it.
        ou_notifications::set_installation_brand(std::sync::Arc::new(|| {
            ou_notifications::InstallationBrand {
                product_name: Some("Acme Ops".to_string()),
                ..Default::default()
            }
        }));
        let request = ask(&new, &record, Some("Ana")).request(
            ALEX,
            true,
            NotificationChannelsScope::All,
            None,
        );
        assert!(request
            .workspace_markdown
            .unwrap_or_default()
            .ends_with("[View in Acme Ops](https://app.example.com/i/3/public-notes)"));
        Ok(())
    }

    #[test]
    fn the_last_steps_message_says_the_note_or_its_edit_is_published() -> Result<(), String> {
        let (record, waits) = (
            record(),
            FeedMarkdown::as_markdown("It waits for Legal: Bob."),
        );
        for (is_edit, starts, then) in [
            (
                false,
                "📝 **Approval needed: public note on ",
                "Once you approve it, it will be published on status pages right away, and subscribers will be told about it if the note says to notify them.",
            ),
            (
                true,
                "📝 **Approval needed: edit of a public note on ",
                "Once you approve it, status pages will show the edited note right away.",
            ),
        ] {
            let of = note(is_edit);
            // OneUptime sent it: nobody is named.
            let chat = ask(&of, &record, None).in_chat(value(true, is_edit), "signed", &waits);
            let [PostBlock::Markdown(intro), _, PostBlock::Markdown(said), PostBlock::Buttons(buttons)] =
                chat.blocks.as_slice()
            else {
                return Err(format!("{:?}", chat.blocks));
            };
            assert!(intro.starts_with(starts), "{intro}");
            assert!(intro.contains("**\n\nIt waits for Legal: Bob.\n\n"), "{intro}");
            assert_eq!(said, then);
            assert_eq!(buttons[0].title, "Approve and publish");
        }
        Ok(())
    }
}
