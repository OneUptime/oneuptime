//! What a record's feed, and its Slack, Microsoft Teams, Mattermost and Matrix channels, say of a
//! note posted on it or edited (Node's `*InternalNoteService` and `*PublicNoteService`): the note,
//! with links to the files attached to it. One saved from a chat message says who wrote it there,
//! and the channel it was written in is not told again (`SavedChatMessageNote`).

use crate::created_entries::moment;
use crate::feed::{find_by_id, member_name, text_of, BLUE_500};
use crate::record_entries::{RecordEntry, RecordFeeds};
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{
    WorkspaceChannelToSkip, WorkspaceEventType, WorkspaceRecord, WorkspaceType,
};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The color a public note is shown in (`Indigo500`).
pub const INDIGO_500: &str = "#6366f1";

/// The longest name of a chat message's author (`SAVED_CHAT_MESSAGE_AUTHOR_NAME_MAX_LENGTH`).
const MAX_AUTHOR_NAME_LENGTH: usize = 100;

/// Whether the people who follow a record on its status pages read a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteKind {
    /// Only the project's people do.
    Private,
    /// Its status pages show it.
    Public,
}

/// The Slack or Microsoft Teams message a note was saved from (`SavedChatMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct SavedFrom {
    workspace_type: WorkspaceType,
    author_name: String,
    author_user_id: Option<String>,
}

/// A name on one line, without control characters, of at most 100 characters.
fn clean_name(name: &str) -> String {
    let spaced: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let words: Vec<&str> = spaced.split_whitespace().collect();
    let cut: String = words
        .join(" ")
        .chars()
        .take(MAX_AUTHOR_NAME_LENGTH)
        .collect();
    cut.trim().to_string()
}

impl SavedFrom {
    /// Reads a note's `savedFromChatMessage`; none for a note somebody wrote in OneUptime.
    fn read(note: &PgRow) -> Option<Self> {
        let saved = note.get("savedFromChatMessage")?;
        let text = |key: &str| saved.get(key).and_then(Value::as_str).unwrap_or_default();
        let workspace_type = WorkspaceType::from_value(text("workspaceType"))
            .filter(|of| matches!(of, WorkspaceType::Slack | WorkspaceType::MicrosoftTeams))?;
        Some(Self {
            workspace_type,
            author_name: clean_name(text("authorName")),
            author_user_id: Some(text("authorUserId"))
                .filter(|user_id| !user_id.is_empty())
                .map(str::to_lowercase),
        })
    }

    fn author(&self) -> &str {
        if self.author_name.is_empty() {
            "Someone"
        } else {
            &self.author_name
        }
    }

    const fn workspace(&self) -> &'static str {
        match self.workspace_type {
            WorkspaceType::MicrosoftTeams => "Microsoft Teams",
            _ => "Slack",
        }
    }

    /// The channel the message is in, which needs no telling (`getSourceChannel`).
    fn channel(&self, note: &PgRow) -> Option<WorkspaceChannelToSkip> {
        let key = text_of(note, "postedFromSlackMessageId")?.trim();
        let (channel_id, _) = key.rsplit_once(':').filter(|(id, _)| !id.is_empty())?;
        Some(WorkspaceChannelToSkip {
            workspace_type: self.workspace_type,
            channel_id: channel_id.to_string(),
        })
    }
}

/// Who saved a note from a chat message, named when they did not write the message themselves
/// (`getSavedByName`).
async fn saved_by(service: &PgService, saved: &SavedFrom, user_id: Option<&str>) -> Option<String> {
    let user_id = user_id.filter(|user_id| !user_id.is_empty())?;
    if saved
        .author_user_id
        .as_deref()
        .is_some_and(|author| author.eq_ignore_ascii_case(user_id))
    {
        return None;
    }
    let user = find_by_id(service, "User", user_id, &["name", "email"])
        .await
        .ok()
        .flatten()?;
    let name = member_name(text_of(&user, "name"), text_of(&user, "email"));
    Some(name).filter(|name| !name.is_empty())
}

/// A note as its entry quotes it: its words, the files attached to it, and who approved it.
async fn note_words(
    service: &PgService,
    of: NoteTable,
    note: &PgRow,
    approved_by: &[String],
) -> MarkdownText {
    let words = FeedMarkdown::as_markdown(text_of(note, "note").unwrap_or_default().trim());
    let files = match attachments(service, of, note).await {
        Ok(files) => files,
        Err(error) => {
            tracing::error!(
                table = of.table,
                error = %error,
                "the files attached to a note could not be read for its feed entry"
            );
            FeedMarkdown::as_markdown("")
        }
    };
    let approved_by = approved_by_line(approved_by);
    FeedMarkdown::template(
        &["", "", "", ""],
        &[
            MarkdownArg::Markdown(&words),
            MarkdownArg::Markdown(&files),
            MarkdownArg::Markdown(&approved_by),
        ],
    )
}

/// Who approved a public note before it was published (`PublicNoteApprovalFeed.approvedByLine`);
/// nothing for one that needed no approval.
fn approved_by_line(names: &[String]) -> MarkdownText {
    if names.is_empty() {
        return FeedMarkdown::as_markdown("");
    }
    let names: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::from).collect();
    let names = FeedMarkdown::join(&names, ", ");
    FeedMarkdown::template(&["\n\nApproved by ", "."], &[MarkdownArg::Markdown(&names)])
}

/// The files attached to a note, each linked to where its note's API serves it
/// (`FileAttachmentMarkdownUtil.buildAttachmentMarkdown`); by name alone for a note whose API
/// serves none.
async fn attachments(
    service: &PgService,
    of: NoteTable,
    note: &PgRow,
) -> Result<MarkdownText, DbError> {
    let empty = || FeedMarkdown::as_markdown("");
    let (Some(note_id), Some(table)) = (text_of(note, "_id"), find_table(of.table)) else {
        return Ok(empty());
    };
    let found = service
        .find_by(
            table,
            Map::from_iter([("_id".to_string(), json!(note_id))]),
            Some(&Map::from_iter([
                ("projectId".to_string(), json!(true)),
                (
                    "attachments".to_string(),
                    json!({ "_id": true, "name": true }),
                ),
            ])),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let Some(row) = found.rows.first() else {
        return Ok(empty());
    };
    let project_id = text_of(row, "projectId").unwrap_or_default();
    let files: Vec<MarkdownText> = row
        .get("attachments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|file| {
            let id = file.get("_id").and_then(Value::as_str)?;
            let name = file
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or("Attachment");
            Some(match of.attachment_path {
                Some(path) if !project_id.is_empty() => FeedMarkdown::link(
                    MarkdownArg::Text(name),
                    &format!("/api{path}/{project_id}/{note_id}/{id}"),
                ),
                _ => FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(name)]),
            })
        })
        .collect();
    if files.is_empty() {
        return Ok(empty());
    }
    let items: Vec<MarkdownArg<'_>> = files.iter().map(MarkdownArg::Markdown).collect();
    let list = FeedMarkdown::bullet_list(&items, None);
    Ok(FeedMarkdown::template(
        &["\n\n**Attachments:**\n\n", "\n"],
        &[MarkdownArg::Markdown(&list)],
    ))
}

/// A note posted on a record: `📄 posted **private note** for this [Incident INC-7](…):`, then the
/// note. One saved from a chat message says who wrote it there, and who saved it.
async fn note_posted(
    service: &PgService,
    kind: NoteKind,
    record: &MarkdownText,
    saved: Option<&SavedFrom>,
    posted_by: Option<&str>,
    words: &MarkdownText,
) -> String {
    let (posted, on_status_page) = match kind {
        NoteKind::Private => ("posted **private note** for this ", ""),
        NoteKind::Public => ("posted **public note** for this ", " on status page"),
    };
    let Some(saved) = saved else {
        let opening = format!("📄 {posted}");
        let before_words = format!("{on_status_page}:\n\n");
        return FeedMarkdown::template(
            &[&opening, &before_words, ""],
            &[MarkdownArg::Markdown(record), MarkdownArg::Markdown(words)],
        )
        .into_string();
    };
    let author = saved.author();
    let where_posted = format!("** {posted}");
    let via = format!("{on_status_page} via {}", saved.workspace());
    let lead = FeedMarkdown::template(
        &["📄 **", &where_posted, &via],
        &[MarkdownArg::Text(author), MarkdownArg::Markdown(record)],
    );
    let saved_by = saved_by(service, saved, posted_by)
        .await
        .map(|name| clean_name(&name))
        .filter(|name| !name.is_empty() && name != author);
    match &saved_by {
        Some(name) => FeedMarkdown::template(
            &["", " (note added by ", "):\n\n", ""],
            &[
                MarkdownArg::Markdown(&lead),
                MarkdownArg::Text(name),
                MarkdownArg::Markdown(words),
            ],
        ),
        None => FeedMarkdown::template(
            &["", ":\n\n", ""],
            &[MarkdownArg::Markdown(&lead), MarkdownArg::Markdown(words)],
        ),
    }
    .into_string()
}

/// A note edited: `📄 updated **Private Note** for this [Incident INC-7](…)`, then the note as it
/// is now.
fn note_updated(kind: NoteKind, record: &MarkdownText, words: &MarkdownText) -> String {
    let opening = match kind {
        NoteKind::Private => "📄 updated **Private Note** for this ",
        NoteKind::Public => "📄 updated **Public Note** for this ",
    };
    FeedMarkdown::template(
        &[opening, "\n\n", ""],
        &[MarkdownArg::Markdown(record), MarkdownArg::Markdown(words)],
    )
    .into_string()
}

/// A table of notes on one kind of record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoteTable {
    /// The table.
    pub table: &'static str,
    /// Who reads its notes.
    pub kind: NoteKind,
    record_type: WorkspaceEventType,
    record_column: &'static str,
    /// Where its notes' API serves the files attached to one, before the project's id; none where
    /// it serves none.
    attachment_path: Option<&'static str>,
}

/// Every table of notes on a record with a feed.
pub const NOTE_TABLES: [NoteTable; 8] = {
    use NoteKind::{Private, Public};
    use WorkspaceEventType as Record;
    const fn of(
        table: &'static str,
        kind: NoteKind,
        record_type: Record,
        record_column: &'static str,
        attachment_path: Option<&'static str>,
    ) -> NoteTable {
        NoteTable {
            table,
            kind,
            record_type,
            record_column,
            attachment_path,
        }
    }
    [
        of(
            "IncidentInternalNote",
            Private,
            Record::Incident,
            "incidentId",
            Some("/incident-internal-note/attachment"),
        ),
        of(
            "AlertInternalNote",
            Private,
            Record::Alert,
            "alertId",
            Some("/alert-internal-note/attachment"),
        ),
        of(
            "IncidentEpisodeInternalNote",
            Private,
            Record::IncidentEpisode,
            "incidentEpisodeId",
            None,
        ),
        of(
            "AlertEpisodeInternalNote",
            Private,
            Record::AlertEpisode,
            "alertEpisodeId",
            None,
        ),
        of(
            "ScheduledMaintenanceInternalNote",
            Private,
            Record::ScheduledMaintenance,
            "scheduledMaintenanceId",
            Some("/scheduled-maintenance-internal-note/attachment"),
        ),
        of(
            "IncidentPublicNote",
            Public,
            Record::Incident,
            "incidentId",
            Some("/incident-public-note/attachment"),
        ),
        of(
            "IncidentEpisodePublicNote",
            Public,
            Record::IncidentEpisode,
            "incidentEpisodeId",
            Some("/incident-episode-public-note/attachment"),
        ),
        of(
            "ScheduledMaintenancePublicNote",
            Public,
            Record::ScheduledMaintenance,
            "scheduledMaintenanceId",
            Some("/scheduled-maintenance-public-note/attachment"),
        ),
    ]
};

impl NoteTable {
    /// The notes `table` holds.
    pub fn named(table: &str) -> Option<Self> {
        NOTE_TABLES.into_iter().find(|of| of.table == table)
    }

    const fn entry_type(self) -> &'static str {
        match self.kind {
            NoteKind::Private => "PrivateNote",
            NoteKind::Public => "PublicNote",
        }
    }

    /// The record a note of it is on.
    fn record_of(self, note: &PgRow) -> Option<WorkspaceRecord> {
        Some(WorkspaceRecord::new(
            text_of(note, "projectId")?,
            self.record_type,
            text_of(note, self.record_column)?,
        ))
    }
}

/// When a private note that was saved from a chat message is filed: when the message was posted.
/// Any other note is filed as it is saved, a public one too, as its status page shows it from then
/// on.
fn filed_at(of: NoteTable, note: &PgRow) -> Option<DateTime<Utc>> {
    if of.kind == NoteKind::Public {
        return None;
    }
    SavedFrom::read(note)?;
    moment(note, "postedAt")
}

impl RecordFeeds {
    /// Writes in its record's feed that the note `note` was posted, and posts it in the record's
    /// channels: `approved_by` are those whose approval published it.
    pub async fn tell_note_posted(
        &self,
        service: &PgService,
        of: NoteTable,
        note: &PgRow,
        approved_by: &[String],
        props: &InteractionProps,
    ) {
        let Some(record) = of.record_of(note) else {
            return;
        };
        let posted = async {
            let name = self.name(service, &record).await?.markdown();
            let saved = SavedFrom::read(note);
            let posted_by = text_of(note, "createdByUserId");
            let words = note_words(service, of, note, approved_by).await;
            let markdown =
                note_posted(service, of.kind, &name, saved.as_ref(), posted_by, &words).await;
            let color = match of.kind {
                NoteKind::Private => BLUE_500,
                NoteKind::Public => INDIGO_500,
            };
            let mut entry = RecordEntry::new(of.entry_type(), markdown)
                .color(color)
                .made_by(posted_by, props)
                .posted_with_author();
            if let Some(saved) = &saved {
                entry = entry.except_in(saved.channel(note));
                if let Some(message) = note.get("savedFromChatMessage") {
                    entry = entry.saved_from(message.clone());
                }
                if let Some(at) = filed_at(of, note) {
                    entry = entry.at(at);
                }
            }
            self.write(service, &record, entry).await;
            Ok::<_, DbError>(())
        };
        log_failure(&record, posted.await);
    }

    /// Writes in its record's feed that the note `note_id` was edited, as it reads now, and posts
    /// it in the record's channels. One that waits to be approved is told of once it is published.
    pub async fn tell_note_updated(
        &self,
        service: &PgService,
        of: NoteTable,
        note_id: Uuid,
        approved_by: &[String],
        props: &InteractionProps,
    ) {
        let mut columns = vec!["_id", "note", "projectId", of.record_column];
        if of.kind == NoteKind::Public {
            columns.push("isPublished");
        }
        let note = match find_by_id(service, of.table, &note_id.to_string(), &columns).await {
            Ok(note) => note.filter(|note| note.get("isPublished") != Some(&json!(false))),
            Err(error) => {
                tracing::error!(
                    table = of.table,
                    %note_id,
                    error = %error,
                    "an edited note could not be read for its record's feed"
                );
                None
            }
        };
        let Some((note, record)) = note.and_then(|note| {
            let record = of.record_of(&note)?;
            Some((note, record))
        }) else {
            return;
        };
        let updated = async {
            let name = self.name(service, &record).await?.markdown();
            let words = note_words(service, of, &note, approved_by).await;
            let entry = RecordEntry::new(of.entry_type(), note_updated(of.kind, &name, &words))
                .color(BLUE_500)
                .made_by(None, props)
                .posted_with_author();
            self.write(service, &record, entry).await;
            Ok::<_, DbError>(())
        };
        log_failure(&record, updated.await);
    }
}

fn log_failure(record: &WorkspaceRecord, told: Result<(), DbError>) {
    if let Err(error) = told {
        tracing::error!(
            record_id = %record.id,
            event_type = record.event_type.as_str(),
            error = %error,
            "a note could not be written in its record's feed"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> MarkdownText {
        FeedMarkdown::as_markdown("[Incident INC-7](https://ou.test/i)")
    }

    fn row(row: Value) -> PgRow {
        row.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_note_saved_from_a_chat_message_says_where_it_was_written() {
        let note = row(json!({
            "savedFromChatMessage": { "workspaceType": "MicrosoftTeams", "authorName": " Ana\n Lee " },
            "postedFromSlackMessageId": "19:ops@thread.tacv2:170",
        }));
        let saved = SavedFrom::read(&note);
        assert_eq!(saved.as_ref().map(SavedFrom::author), Some("Ana Lee"));
        assert_eq!(
            saved.as_ref().and_then(|saved| saved.channel(&note)),
            Some(WorkspaceChannelToSkip {
                workspace_type: WorkspaceType::MicrosoftTeams,
                channel_id: "19:ops@thread.tacv2".to_string(),
            })
        );
        assert_eq!(
            SavedFrom::read(&row(json!({ "savedFromChatMessage": null }))),
            None
        );
        assert_eq!(
            note_updated(
                NoteKind::Public,
                &link(),
                &FeedMarkdown::as_markdown("Back up")
            ),
            "📄 updated **Public Note** for this [Incident INC-7](https://ou.test/i)\n\nBack up"
        );
    }

    #[test]
    fn a_private_note_from_a_chat_message_is_filed_when_the_message_was_posted() {
        let posted_at = "2026-03-01T14:03:00+00:00";
        let written = row(json!({ "postedAt": posted_at }));
        let mut saved = written.clone();
        saved.insert(
            "savedFromChatMessage".to_string(),
            json!({ "workspaceType": "Slack", "authorName": "Ana Lee" }),
        );
        for of in NOTE_TABLES {
            let is_private = of.table.ends_with("InternalNote");
            assert_eq!(
                filed_at(of, &saved).map(|at| at.to_rfc3339()).as_deref(),
                is_private.then_some(posted_at),
                "{}",
                of.table
            );
            assert_eq!(filed_at(of, &written), None, "{}", of.table);
        }
    }

    #[test]
    fn every_table_of_notes_names_its_record() {
        for of in NOTE_TABLES {
            let table = find_table(of.table);
            assert!(
                table.is_some_and(|table| table.find_column(of.record_column).is_some()),
                "{}",
                of.table
            );
            let mut note = row(json!({ "projectId": "p" }));
            note.insert(of.record_column.to_string(), json!("r"));
            assert_eq!(
                of.record_of(&note),
                Some(WorkspaceRecord::new("p", of.record_type, "r"))
            );
        }
        assert_eq!(NoteTable::named("IncidentFeed"), None);
    }

    #[test]
    fn a_note_names_who_approved_it() {
        assert!(approved_by_line(&[]).is_empty());
        assert_eq!(
            approved_by_line(&["Ana".to_string(), "Bob".to_string()]).as_str(),
            "\n\nApproved by Ana, Bob."
        );

        let anon = row(json!({
            "savedFromChatMessage": { "workspaceType": "Slack", "authorName": "   ", "authorUserId": "USER-1" },
            "postedFromSlackMessageId": ":170",
        }));
        let saved = SavedFrom::read(&anon);
        assert_eq!(saved.as_ref().map(SavedFrom::author), Some("Someone"));
        assert_eq!(saved.as_ref().map(SavedFrom::workspace), Some("Slack"));
        assert_eq!(saved.as_ref().and_then(|s| s.channel(&anon)), None);
        assert_eq!(
            note_updated(
                NoteKind::Private,
                &link(),
                &FeedMarkdown::as_markdown("Investigating")
            ),
            "📄 updated **Private Note** for this [Incident INC-7](https://ou.test/i)\n\nInvestigating"
        );
        assert_eq!(
            NoteTable::named("IncidentInternalNote").map(|t| t.kind),
            Some(NoteKind::Private)
        );
        log_failure(
            &WorkspaceRecord::new("p", WorkspaceEventType::Incident, "i"),
            Err(DbError::BadData("simulated".to_string())),
        );
    }
}
