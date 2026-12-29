//! What somebody who pressed a button on a record is told: that it is done or, when they came too
//! late, who did it before them and when (Node's `WorkspaceActionAnswers`).

use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{DbError, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::entry_words::StateStage;
use ou_model_hooks::feed::member_name;
use ou_model_hooks::state_changes::{state_tables, RecordStates, StateMeaning};
use ou_model_hooks::state_labels;
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::BTreeSet;
use uuid::Uuid;

use super::{bold_link, record_heading, ChatAnswer};
use crate::chat_members::ChatRecordKind;
use crate::connect_requests::WorkspacePendingActionKind;
use crate::record_channels::record::{dashboard_link, RecordFacts};
use crate::workspace_message_time::time;

/// How much of a record's state timeline is read, oldest first.
const TIMELINE_READ_LIMIT: i64 = 1_000;

/// How far along a record is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Standing {
    NotStarted,
    /// Acknowledged, or a maintenance event that has started and is not complete.
    UnderWay,
    /// Resolved, or a maintenance event that is complete.
    Over,
}

impl Standing {
    /// A state of the project's own counts as the built-in one it is placed after.
    fn of(state: Option<&StateMeaning>, is_maintenance: bool) -> Self {
        match state.map(|state| state.stage) {
            Some(StateStage::Over) => Self::Over,
            Some(StateStage::UnderWay { .. }) => Self::UnderWay,
            // It has ended, and is not complete yet.
            Some(StateStage::Other) if is_maintenance => Self::UnderWay,
            _ => Self::NotStarted,
        }
    }

    /// Where a record is once `button` was pressed; none for a button that moves nothing.
    const fn after(button: WorkspacePendingActionKind) -> Option<Self> {
        use WorkspacePendingActionKind as Button;
        match button {
            Button::Acknowledge | Button::MarkAsOngoing => Some(Self::UnderWay),
            Button::Resolve | Button::MarkAsComplete => Some(Self::Over),
            Button::SavePrivateNote | Button::SavePublicNote | Button::ApprovePublicNote => None,
        }
    }

    const fn verb(self, is_maintenance: bool) -> &'static str {
        match (self, is_maintenance) {
            (Self::Over, false) => "resolved",
            (Self::Over, true) => "completed",
            (_, false) => "acknowledged",
            (_, true) => "marked as ongoing",
        }
    }
}

/// A row of a record's state timeline: its state, since when, and the name and the address of
/// whoever moved the record into it.
type TimelineRow = (Option<Uuid>, DateTime<Utc>, Option<String>, Option<String>);

/// The change that took a record to where it `stands`, the last one when it was opened again
/// since: when, and who did it. No name for a monitor, a workflow or the clock.
fn change_to(
    stands: Standing,
    timeline: &[TimelineRow],
    standing_in: impl Fn(Uuid) -> Standing,
) -> Option<(DateTime<Utc>, String)> {
    let mut change = None;
    let mut before = Standing::NotStarted;
    for (state_id, at, name, email) in timeline {
        let now = state_id.map_or(Standing::NotStarted, &standing_in);
        if now >= stands && before < stands {
            change = Some((*at, member_name(name.as_deref(), email.as_deref())));
        }
        before = now;
    }
    change
}

/// Where a record was already when somebody pressed a button on it: how far along, and when it got
/// there and by whom, where that is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Already {
    stands: Standing,
    change: Option<(DateTime<Utc>, String)>,
}

/// A record somebody pressed a button of, as an answer names it.
#[derive(Debug, Clone)]
pub(crate) struct PressedRecord {
    record: WorkspaceRecord,
    /// "incident".
    noun: &'static str,
    /// "Incident INC-2".
    pub(crate) label: String,
    /// The same in bold, with its link.
    pub(crate) name: MarkdownText,
    /// What a form about it opens with.
    pub(crate) heading: MarkdownText,
    pub(crate) state_id: Option<String>,
    pub(crate) is_private: bool,
}

impl PressedRecord {
    /// The record as it is now; none when it is gone. `base_url` is the server's own address.
    pub(crate) async fn read(
        pool: &PgPool,
        base_url: Option<&str>,
        project_id: Uuid,
        kind: ChatRecordKind,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let record =
            WorkspaceRecord::new(project_id.to_string(), kind.event_type(), id.to_string());
        let Some(facts) = RecordFacts::read(pool, &record).await? else {
            return Ok(None);
        };
        let label = facts.display_name();
        let link = base_url.map(|base_url| dashboard_link(base_url, &record));
        Ok(Some(Self {
            name: bold_link(&label, link.as_deref()),
            heading: record_heading(&facts.number_text(), &facts.title, link.as_deref()),
            label,
            noun: kind.noun(),
            state_id: facts.state_id,
            is_private: facts.is_private,
            record,
        }))
    }

    fn is_maintenance(&self) -> bool {
        self.record.event_type == WorkspaceEventType::ScheduledMaintenance
    }

    /// "✅ You acknowledged **Incident INC-2**." (`getDoneAnswer`).
    pub(crate) fn done(&self, button: WorkspacePendingActionKind) -> ChatAnswer {
        use WorkspacePendingActionKind as Button;
        let (verb, after) = match button {
            Button::Acknowledge => ("acknowledged", ""),
            Button::MarkAsOngoing => ("marked", " as ongoing"),
            Button::MarkAsComplete => ("completed", ""),
            _ => ("resolved", ""),
        };
        let markdown = FeedMarkdown::template(
            &["✅ You ", " ", &format!("{after}.")],
            &[MarkdownArg::Text(verb), MarkdownArg::Markdown(&self.name)],
        );
        ChatAnswer {
            markdown: markdown.into_string(),
            text: format!("You {verb} {}{after}", self.label),
        }
    }

    /// The states a record of its kind can be in, in its project.
    pub(crate) async fn states(&self, service: &PgService) -> Result<RecordStates, DbError> {
        RecordStates::read(service, &self.record).await
    }

    /// Those of them the record is not offered: the ones for other labels than its own.
    pub(crate) async fn states_not_offered(
        &self,
        service: &PgService,
    ) -> Result<BTreeSet<String>, DbError> {
        state_labels::states_not_offered(service, &self.record).await
    }

    /// Whether the record is already where `button` would take it, or further along.
    pub(crate) async fn already(
        &self,
        pool: &PgPool,
        service: &PgService,
        button: WorkspacePendingActionKind,
    ) -> Result<Option<Already>, DbError> {
        let states = self.states(service).await?;
        let is_maintenance = self.is_maintenance();
        let standing_in =
            |state_id: &str| Standing::of(states.get(state_id).as_ref(), is_maintenance);
        let stands = self
            .state_id
            .as_deref()
            .map_or(Standing::NotStarted, standing_in);
        if Standing::after(button).is_none_or(|asked| stands < asked) {
            return Ok(None);
        }
        let timeline = self.timeline(pool).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "Could not read who moved a record on before a late press.");
            Vec::new()
        });
        let change = change_to(stands, &timeline, |id| standing_in(&id.to_string()));
        Ok(Some(Already { stands, change }))
    }

    /// What whoever pressed too late is told (`getAlreadyAnswer`):
    ///
    /// > ✅ **Incident INC-2** was already acknowledged by **Simon Lee** at 6:07 PM.
    pub(crate) fn too_late(&self, already: &Already) -> ChatAnswer {
        let (markdown, text) = self.stands_already(already);
        let markdown = MarkdownArg::Markdown(&markdown);
        ChatAnswer {
            markdown: FeedMarkdown::template(&["✅ ", "."], &[markdown]).into_string(),
            text,
        }
    }

    /// What whoever asks for something about the record is told once it is resolved, and that
    /// `nothing` came of it; none while it is open.
    pub(crate) async fn resolved(
        &self,
        pool: &PgPool,
        service: &PgService,
        nothing: &str,
    ) -> Result<Option<ChatAnswer>, DbError> {
        let resolve = WorkspacePendingActionKind::Resolve;
        let already = self.already(pool, service, resolve).await?;
        Ok(already.map(|already| self.too_late_for(&already, nothing)))
    }

    /// > **Incident INC-2** was already resolved by **Simon Lee** at 6:07 PM, so nobody was paged.
    fn too_late_for(&self, already: &Already, nothing: &str) -> ChatAnswer {
        let (markdown, text) = self.stands_already(already);
        let end = format!(", so {nothing}.");
        let markdown = MarkdownArg::Markdown(&markdown);
        ChatAnswer {
            markdown: FeedMarkdown::template(&["", &end], &[markdown]).into_string(),
            text: format!("{text}, so {nothing}"),
        }
    }

    /// Where the record is already, since when and by whom, without its last dot; and the same in
    /// short.
    fn stands_already(&self, already: &Already) -> (MarkdownText, String) {
        let (name, label) = (MarkdownArg::Markdown(&self.name), &self.label);
        let stands = already.stands;
        let verb = stands.verb(self.is_maintenance());
        match &already.change {
            Some((at, by)) if !by.is_empty() => (
                FeedMarkdown::template(
                    &["", " was already ", " by **", "** at ", ""],
                    &[
                        name,
                        MarkdownArg::Text(verb),
                        MarkdownArg::Text(by),
                        MarkdownArg::Markdown(&time(*at)),
                    ],
                ),
                format!("{label} was already {verb} by {by}"),
            ),
            Some((at, _)) => (
                FeedMarkdown::template(
                    &["", " was already ", " at ", ""],
                    &[
                        name,
                        MarkdownArg::Text(verb),
                        MarkdownArg::Markdown(&time(*at)),
                    ],
                ),
                format!("{label} was already {verb}"),
            ),
            None => {
                // An event that has started may have ended since.
                let is = match (stands, self.is_maintenance()) {
                    (Standing::UnderWay, true) => "has already started".to_owned(),
                    _ => format!("is already {verb}"),
                };
                let markdown =
                    FeedMarkdown::template(&["", " ", ""], &[name, MarkdownArg::Text(&is)]);
                (markdown, format!("{label} {is}"))
            }
        }
    }

    /// What whoever pressed Acknowledge too late is told when that answered the pages that still
    /// went out to them (`getPageAcknowledgedAnswer`):
    ///
    /// > ✅ You acknowledged the page for **Incident INC-2**, so paging stopped. **Simon Lee**
    /// > acknowledged the incident at 6:07 PM.
    pub(crate) fn page_answered(&self, already: &Already) -> ChatAnswer {
        let answered = FeedMarkdown::template(
            &["✅ You acknowledged the page for ", ", so paging stopped."],
            &[MarkdownArg::Markdown(&self.name)],
        );
        let noun = self.noun;
        let markdown = match &already.change {
            Some((at, by)) if !by.is_empty() => FeedMarkdown::template(
                &["", " **", &format!("** acknowledged the {noun} at "), "."],
                &[
                    MarkdownArg::Markdown(&answered),
                    MarkdownArg::Text(by),
                    MarkdownArg::Markdown(&time(*at)),
                ],
            ),
            Some((at, _)) => FeedMarkdown::template(
                &["", &format!(" The {noun} was acknowledged at "), "."],
                &[
                    MarkdownArg::Markdown(&answered),
                    MarkdownArg::Markdown(&time(*at)),
                ],
            ),
            None => answered,
        };
        ChatAnswer {
            markdown: markdown.into_string(),
            text: format!(
                "You acknowledged the page for {}, so paging stopped",
                self.label
            ),
        }
    }

    async fn timeline(&self, pool: &PgPool) -> Result<Vec<TimelineRow>, sqlx::Error> {
        let (Some((_, [timeline, key, state_column])), Ok(id), Ok(project_id)) = (
            state_tables(self.record.event_type),
            Uuid::try_parse(&self.record.id),
            Uuid::try_parse(&self.record.project_id),
        ) else {
            return Ok(Vec::new());
        };
        sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT t."{state_column}", COALESCE(t."startsAt", t."createdAt") AS "since",
                      u."name"::text, u."email"::text
               FROM "{timeline}" t LEFT JOIN "User" u ON u."_id" = t."createdByUserId"
               WHERE t."{key}" = $1 AND t."projectId" = $2 AND t."deletedAt" IS NULL
               ORDER BY "since" ASC LIMIT $3"#
        )))
        .bind(id)
        .bind(project_id)
        .bind(TIMELINE_READ_LIMIT)
        .fetch_all(pool)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WorkspacePendingActionKind as Button;

    fn at(minute: u32) -> DateTime<Utc> {
        DateTime::from_timestamp(1_766_570_400 + i64::from(minute) * 60, 0).unwrap_or_default()
    }

    fn incident() -> PressedRecord {
        PressedRecord {
            record: WorkspaceRecord::new("p", WorkspaceEventType::Incident, "i"),
            noun: "incident",
            label: "Incident INC-2".to_owned(),
            name: bold_link("Incident INC-2", None),
            heading: record_heading("INC-2", "Checkout is down", None),
            state_id: None,
            is_private: false,
        }
    }

    fn event(label: &str, link: Option<&str>) -> PressedRecord {
        PressedRecord {
            record: WorkspaceRecord::new("p", WorkspaceEventType::ScheduledMaintenance, "m"),
            noun: "scheduled maintenance event",
            label: label.to_owned(),
            name: bold_link(label, link),
            heading: record_heading("#3", "Upgrade", link),
            state_id: None,
            is_private: false,
        }
    }

    #[test]
    fn whoever_presses_is_told_what_they_did() {
        let done = incident().done(Button::Acknowledge);
        assert_eq!(done.markdown, "✅ You acknowledged **Incident INC-2**.");
        assert_eq!(done.text, "You acknowledged Incident INC-2");
        let event = event(
            "Scheduled Maintenance #3",
            Some("https://oneuptime.example.com/m"),
        );
        assert_eq!(
            event.done(Button::MarkAsComplete).markdown,
            "✅ You completed **[Scheduled Maintenance #3](https://oneuptime.example.com/m)**."
        );
        assert_eq!(
            event.done(Button::MarkAsOngoing).text,
            "You marked Scheduled Maintenance #3 as ongoing"
        );
    }

    #[test]
    fn whoever_comes_too_late_is_told_who_was_first() {
        let incident = incident();
        let by_jane = Some((at(7), "Jane Doe".to_owned()));
        for (stands, change, markdown, text) in [
            (
                Standing::UnderWay,
                by_jane.clone(),
                "✅ **Incident INC-2** was already acknowledged by **Jane Doe** at {{TIME(2025-12-24T10:07:00Z)}}.",
                "Incident INC-2 was already acknowledged by Jane Doe",
            ),
            (
                Standing::Over,
                Some((at(7), String::new())),
                "✅ **Incident INC-2** was already resolved at {{TIME(2025-12-24T10:07:00Z)}}.",
                "Incident INC-2 was already resolved",
            ),
            (
                Standing::Over,
                None,
                "✅ **Incident INC-2** is already resolved.",
                "Incident INC-2 is already resolved",
            ),
        ] {
            let told = incident.too_late(&Already { stands, change });
            assert_eq!(told.markdown, markdown);
            assert_eq!(told.text, text);
        }
        let event = event("Scheduled Maintenance SM-3", None);
        let text = |stands| {
            let already = Already {
                stands,
                change: None,
            };
            event.too_late(&already).text
        };
        assert_eq!(
            text(Standing::UnderWay),
            "Scheduled Maintenance SM-3 has already started"
        );
        assert_eq!(
            text(Standing::Over),
            "Scheduled Maintenance SM-3 is already completed"
        );
    }

    #[test]
    fn whoever_asks_for_something_about_a_resolved_record_is_told_nothing_came_of_it() {
        for (change, markdown, text) in [
            (
                Some((at(7), "Jane Doe".to_owned())),
                "**Incident INC-2** was already resolved by **Jane Doe** at {{TIME(2025-12-24T10:07:00Z)}}, so nobody was paged.",
                "Incident INC-2 was already resolved by Jane Doe, so nobody was paged",
            ),
            (
                None,
                "**Incident INC-2** is already resolved, so nobody was paged.",
                "Incident INC-2 is already resolved, so nobody was paged",
            ),
        ] {
            let resolved = Already {
                stands: Standing::Over,
                change,
            };
            let told = incident().too_late_for(&resolved, "nobody was paged");
            assert_eq!(told.markdown, markdown);
            assert_eq!(told.text, text);
        }
    }

    #[test]
    fn whoever_answered_their_own_page_is_told_that_first() {
        for (change, said) in [
            (
                Some((at(7), "Jane Doe".to_owned())),
                "✅ You acknowledged the page for **Incident INC-2**, so paging stopped. **Jane Doe** acknowledged the incident at {{TIME(2025-12-24T10:07:00Z)}}.",
            ),
            (
                Some((at(7), String::new())),
                "✅ You acknowledged the page for **Incident INC-2**, so paging stopped. The incident was acknowledged at {{TIME(2025-12-24T10:07:00Z)}}.",
            ),
            (
                None,
                "✅ You acknowledged the page for **Incident INC-2**, so paging stopped.",
            ),
        ] {
            let told = incident().page_answered(&Already {
                stands: Standing::UnderWay,
                change,
            });
            assert_eq!(told.markdown, said);
            assert_eq!(
                told.text,
                "You acknowledged the page for Incident INC-2, so paging stopped"
            );
        }
    }

    #[test]
    fn the_change_is_the_one_that_took_the_record_there() {
        let [created, acknowledged, looked_into, resolved] = [1, 2, 3, 4].map(Uuid::from_u128);
        let standing_in = |id: Uuid| match id.as_u128() {
            1 => Standing::NotStarted,
            4 => Standing::Over,
            _ => Standing::UnderWay,
        };
        let row = |minute, state: Uuid, name: &str| {
            let email = format!("{name}@example.com");
            (Some(state), at(minute), Some(name.to_owned()), Some(email))
        };
        let to = |stands, timeline: &[TimelineRow]| change_to(stands, timeline, standing_in);

        // Moving on from Acknowledged to a state after it is no new acknowledgement.
        let timeline = [
            row(0, created, "monitor"),
            row(1, acknowledged, "Jane"),
            row(2, looked_into, "Ana"),
        ];
        assert_eq!(
            to(Standing::UnderWay, &timeline),
            Some((at(1), "Jane".to_owned()))
        );
        assert_eq!(to(Standing::Over, &timeline), None);

        // Opened again and acknowledged again: the later one counts.
        let timeline = [
            row(0, created, "monitor"),
            row(1, resolved, "Jane"),
            row(2, created, "monitor"),
            (
                Some(acknowledged),
                at(3),
                None,
                Some("sam@example.com".to_owned()),
            ),
        ];
        assert_eq!(
            to(Standing::UnderWay, &timeline),
            Some((at(3), "sam".to_owned()))
        );
        assert_eq!(
            to(Standing::Over, &timeline),
            Some((at(1), "Jane".to_owned()))
        );
    }

    #[test]
    fn a_maintenance_event_that_has_ended_is_not_complete_yet() {
        let state = |stage| StateMeaning {
            name: String::new(),
            color: None,
            stage,
            is_complete: false,
            is_last: false,
        };
        let ended = state(StateStage::Other);
        assert_eq!(Standing::of(Some(&ended), true), Standing::UnderWay);
        // A state of the project's own before Acknowledged.
        assert_eq!(Standing::of(Some(&ended), false), Standing::NotStarted);
        assert_eq!(Standing::of(None, false), Standing::NotStarted);
        assert_eq!(
            Standing::of(Some(&state(StateStage::Over)), true),
            Standing::Over
        );
    }
}
