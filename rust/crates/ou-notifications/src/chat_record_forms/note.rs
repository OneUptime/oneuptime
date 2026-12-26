//! Add Note: a private note, for the people who can see the record, or a public one, for its
//! status pages (Node's `WorkspaceNoteForm` and `WorkspaceHeldPublicNote`).

use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Value};

use super::{
    id_value, noun, problem, row_of, said, text_in, Asks, FormAbout, FormChoice, FormField,
    FormProblems, FormSent, FormView,
};
use crate::chat_answers::{ChatAnswer, PressedRecord};
use crate::chat_members::{ChatRecordKind, ChatRefusal};
use crate::chat_reader::{id_of, Row};
use crate::public_note_approval::PublicNoteKind;

/// The field of the note, and the one of its kind. A form that offers one kind has only the first.
const NOTE: &str = "note";
const NOTE_TYPE: &str = "noteType";
const PUBLIC: &str = "public";
const PRIVATE: &str = "private";

/// Where the notes on a kind of record are kept, and what adding one is after "You do not have
/// permission to". Alerts and their episodes are on no status page, so they take private ones
/// only.
pub(crate) const fn notes_of(
    kind: ChatRecordKind,
    is_public: bool,
) -> Option<(&'static str, &'static str)> {
    Some(match (kind, is_public) {
        (ChatRecordKind::Incident, true) => {
            ("IncidentPublicNote", "add a public note to this incident")
        }
        (ChatRecordKind::Incident, false) => (
            "IncidentInternalNote",
            "add a private note to this incident",
        ),
        (ChatRecordKind::IncidentEpisode, true) => (
            "IncidentEpisodePublicNote",
            "add a public note to this incident episode",
        ),
        (ChatRecordKind::IncidentEpisode, false) => (
            "IncidentEpisodeInternalNote",
            "add a private note to this incident episode",
        ),
        (ChatRecordKind::Alert, _) => ("AlertInternalNote", "add a private note to this alert"),
        (ChatRecordKind::AlertEpisode, _) => (
            "AlertEpisodeInternalNote",
            "add a private note to this alert episode",
        ),
        (ChatRecordKind::ScheduledMaintenance, true) => (
            "ScheduledMaintenancePublicNote",
            "add a public note to this scheduled maintenance event",
        ),
        (ChatRecordKind::ScheduledMaintenance, false) => (
            "ScheduledMaintenanceInternalNote",
            "add a private note to this scheduled maintenance event",
        ),
        (ChatRecordKind::SecurityCase, _) => return None,
    })
}

/// The public notes of a kind of record; none for one that is on no status page.
pub(crate) const fn public_notes_of(kind: ChatRecordKind) -> Option<PublicNoteKind> {
    match kind {
        ChatRecordKind::Incident => Some(PublicNoteKind::Incident),
        ChatRecordKind::IncidentEpisode => Some(PublicNoteKind::IncidentEpisode),
        ChatRecordKind::ScheduledMaintenance => Some(PublicNoteKind::ScheduledMaintenance),
        ChatRecordKind::Alert | ChatRecordKind::AlertEpisode | ChatRecordKind::SecurityCase => None,
    }
}

pub(super) fn problems(sent: &Row) -> FormProblems {
    let mut problems = FormProblems::new();
    // A form that offers one kind sends none.
    if sent.contains_key(NOTE_TYPE) && ![PUBLIC, PRIVATE].contains(&text_in(sent, &[NOTE_TYPE])) {
        problems.push(problem(NOTE_TYPE, "Pick a note type."));
    }
    if text_in(sent, &[NOTE]).is_empty() {
        problems.push(problem(NOTE, "Type a note."));
    }
    problems
}

impl FormAbout<'_> {
    pub(super) async fn note_form(&self) -> Result<FormView, ChatRefusal> {
        let kind = self.press.kind;
        let (_, action) = self.notes(false)?;
        self.read(&[], action).await?;
        let is_private = self.record(action).await?.is_private;
        let public_notes = public_notes_of(kind).filter(|_| !is_private);
        // Whoever may add one of the two kinds is asked which all the same: the other is refused
        // in its own words when it is sent.
        if let Err(refusal) = self.may_add_note(false).await {
            if public_notes.is_none() || self.may_add_note(true).await.is_err() {
                return Err(refusal);
            }
        }
        let mut fields = Vec::new();
        if let Some(public_notes) = public_notes {
            fields.push(self.note_type(public_notes).await);
        }
        let note = Asks::Text {
            is_multiline: true,
            text: String::new(),
        };
        fields.push(
            FormField::new(NOTE, "Note", "Note", note)
                .hint("Please type in plain text or markdown."),
        );
        let noun = noun(kind);
        Ok(FormView {
            title: if public_notes.is_some() {
                "Add Note"
            } else {
                "Add Private Note"
            },
            heading: is_private.then(|| {
                said(&format!(
                    "🔒 This {noun} is private, so this note is private too: only the people who can see the {noun} can read it."
                ))
            }),
            fields,
            note: None,
        })
    }

    /// The field that asks which kind of note it is.
    async fn note_type(&self, public_notes: PublicNoteKind) -> FormField {
        let project_id = self.forms.member.project_id;
        let is_held = match self.forms.approvals {
            Some(asks) => asks.is_approval_required(project_id, public_notes).await,
            None => false,
        };
        let public = if is_held {
            "Public Note (Posted on Status Page once approved)"
        } else {
            "Public Note (Will be posted on Status Page)"
        };
        let private = format!(
            "Private Note (Only people who can see the {} can read it)",
            noun(self.press.kind)
        );
        let kinds = Asks::One {
            choices: vec![
                FormChoice::new(PUBLIC, public),
                FormChoice::new(PRIVATE, private),
            ],
            picked: None,
        };
        FormField::new(NOTE_TYPE, "Note Type", "Select Note Type", kinds)
    }

    fn notes(&self, is_public: bool) -> Result<(&'static str, &'static str), ChatRefusal> {
        notes_of(self.press.kind, is_public)
            .ok_or_else(|| ChatRefusal::Said("Notes cannot be added to this from chat.".to_owned()))
    }

    async fn may_add_note(&self, is_public: bool) -> Result<(), ChatRefusal> {
        let (table, action) = self.notes(is_public)?;
        self.may_create(table, self.note_row("-"), action).await
    }

    fn note_row(&self, note: &str) -> Row {
        row_of([
            (self.press.kind.key(), id_value(self.id)),
            ("note", json!(note)),
        ])
    }

    pub(super) async fn send_note(&self, sent: &Row) -> Result<FormSent, ChatRefusal> {
        let asked =
            public_notes_of(self.press.kind).filter(|_| text_in(sent, &[NOTE_TYPE]) == PUBLIC);
        let (_, action) = self.notes(asked.is_some())?;
        self.read(&[], action).await?;
        let record = self.record(action).await?;
        // It may have been made private since the form was opened.
        let public_notes = asked.filter(|_| !record.is_private);
        let (table, action) = self.notes(public_notes.is_some())?;
        let note = self.note_row(text_in(sent, &[NOTE]));
        let note = self.create(table, note, action).await?;
        if asked.is_some() && public_notes.is_none() {
            let why = format!(
                "The {} is private, so public notes cannot be added to it.",
                noun(self.press.kind)
            );
            return Ok(FormSent::DoneBut(added("private", &record, Some(&why))));
        }
        let Some(public_notes) = public_notes else {
            return Ok(FormSent::Done(added("private", &record, None)));
        };
        if note.get("isPublished") == Some(&Value::Bool(false)) {
            let waits_for = match (self.forms.approvals, id_of(&note)) {
                (Some(asks), Some(id)) => asks.waits_for(public_notes, id).await,
                _ => None,
            };
            return Ok(FormSent::DoneBut(held(&record, waits_for)));
        }
        Ok(FormSent::Done(added("public", &record, None)))
    }
}

/// "📄 You added a private note to **Incident INC-42**.", and what there is to say about that.
fn added(which: &str, record: &PressedRecord, why: Option<&str>) -> ChatAnswer {
    let added = format!("You added a {which} note to");
    let end = why.map_or_else(String::new, |why| format!(" {why}"));
    ChatAnswer {
        markdown: FeedMarkdown::template(
            &["📄 ", " ", ".", ""],
            &[
                MarkdownArg::Text(&added),
                MarkdownArg::Markdown(&record.name),
                MarkdownArg::Text(&end),
            ],
        )
        .into_string(),
        text: format!("{added} {}", record.label),
    }
}

/// What whoever sent a public note is told that somebody has to approve first:
///
/// > ⏳ Sent for approval: your public note on **Incident INC-42** is published on status pages
/// > once it is approved. It waits for step 1 of 2 (Support): Bob, Platform.
fn held(record: &PressedRecord, waits_for: Option<MarkdownText>) -> ChatAnswer {
    let sentence = FeedMarkdown::template(
        &[
            "⏳ Sent for approval: your public note on ",
            " is published on status pages once it is approved.",
        ],
        &[MarkdownArg::Markdown(&record.name)],
    );
    let parts: Vec<MarkdownText> = [Some(sentence), waits_for].into_iter().flatten().collect();
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    ChatAnswer {
        markdown: FeedMarkdown::join(&parts, " ").into_string(),
        text: format!(
            "Sent for approval: your public note on {} is published on status pages once it is approved",
            record.label
        ),
    }
}
