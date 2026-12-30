//! The lines a change of a record owes its feed, each with the message that the record's Slack,
//! Microsoft Teams, Mattermost and Matrix channels get of it: what an edit changed, that an incident
//! has another postmortem note, that somebody owns the record now. The feed of a resource, such as
//! a host, a service or a database, gets its lines the same way, and no channel hears of them.
//!
//! A line is written once its change is saved. So that it also comes where the database does not
//! answer at that moment, or the server stops, it has a job, queued with the change in the
//! transaction that saves it. The server that made the change writes the line at once, holding the
//! job back meanwhile, and then takes the job back. What it does not get to, the job does, dated at
//! the change. A line has its id from the start: one that its feed holds already is not written a
//! second time, and the job only posts its message.

use crate::card_facts;
use crate::created_entries::moment;
use crate::edit_entries::{carried_written, edited_as, keep_written, select_to_tell};
use crate::entry_words::owner_changed;
use crate::feed::{
    team_name, text_markdown, try_create_feed_item_as, user_markdown, FeedItem, GRAY_500, RED_500,
};
use crate::owner_feeds::{id_of, OwnedResource, OwnerKind};
use crate::record_entries::{is_shown_on_card, RecordEntry, RecordFeeds};
use crate::record_follow_up::keep_job;
use crate::resource_feeds::ResourceFeedHooks;
use crate::state_changes::in_background;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, RECORD_FOLLOW_UP_QUEUE};
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService, UpdateBy};
use ou_markdown::MarkdownArg;
use ou_runtime::again::until_it_works;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The job that writes a line. It runs on [`RECORD_FOLLOW_UP_QUEUE`].
pub const RECORD_LINE_OWED_JOB: &str = "RecordLineOwed";

/// How long the server that made a change has for its lines before their jobs begin.
const HELD_FOR: Duration = Duration::from_secs(60);

/// How long after a change that server still begins a line of it. The lines of a change of many
/// records that it has not come to by then are left to their jobs.
const BEGUN_WITHIN: Duration = Duration::from_secs(30);

/// What PostgreSQL answers where a table is not there.
const NO_SUCH_TABLE: &str = "42P01";

/// What a line says.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Says {
    /// What an edit changed of the record.
    Edited {
        /// The columns the edit writes: their names, without what it writes in them.
        written: PgRow,
        /// The record before it, as [`select_to_tell`] reads one, or the resource.
        before: PgRow,
    },
    /// That the record was edited, in words of the edit's own. No channel hears of it.
    EditedAs {
        /// Those words.
        markdown: String,
    },
    /// That an incident's postmortem note is another than before.
    #[serde(rename_all = "camelCase")]
    PostmortemNote {
        /// Whether there still is one.
        has_note: bool,
    },
    /// That somebody owns the record now, or does not any more.
    #[serde(rename_all = "camelCase")]
    Owner {
        /// Whether it is a person or a team.
        kind: OwnerKind,
        /// Their id.
        id: String,
        /// Whether they were taken off the record.
        is_removed: bool,
    },
}

/// A line, as its job is told of it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    /// The id of its row in the feed.
    id: Uuid,
    /// The kind of its record ([`WorkspaceEventType::as_str`]), or the table of its resource.
    record_type: String,
    record_id: String,
    project_id: String,
    /// When its change was made, and by whom.
    changed_at: DateTime<Utc>,
    /// The monotonic `updatedAt` committed by the Postgres `UPDATE` transaction, when known.
    /// When set, the feed entry's `postedAt` uses this commit timestamp so concurrent updates
    /// whose post-update hooks finish out of order still appear in Postgres commit order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    committed_at: Option<DateTime<Utc>>,
    user_id: Option<String>,
    api_key_id: Option<String>,
    api_key_name: Option<String>,
    says: Says,
}

impl Line {
    fn record(&self) -> Option<WorkspaceRecord> {
        let kind = WorkspaceEventType::from_value(&self.record_type)?;
        Some(WorkspaceRecord::new(
            self.project_id.as_str(),
            kind,
            self.record_id.as_str(),
        ))
    }

    fn made_by(&self) -> InteractionProps {
        InteractionProps {
            user_id: self.user_id.clone(),
            api_key_id: self.api_key_id.clone(),
            api_key_name: self.api_key_name.clone(),
            ..InteractionProps::default()
        }
    }

    fn job(&self) -> JobWithRecord {
        let mut told = self.clone();
        if let Says::Edited { written, before } = &mut told.says {
            keep_written(before, written);
        }
        JobWithRecord {
            queue: RECORD_FOLLOW_UP_QUEUE,
            idempotency_key: format!("record-line:{}", self.id),
            payload: json!({ "jobName": RECORD_LINE_OWED_JOB, "data": told }),
            held_for: HELD_FOR,
        }
    }
}

/// A line that a change owes its record's feed, and the job that writes it where the server that
/// makes the change does not.
#[derive(Debug, Clone)]
pub struct OwedLine {
    line: Line,
    job: JobWithRecord,
    since: Instant,
}

impl OwedLine {
    /// The line that `says` something of a change of `record` that is about to be saved: one made
    /// by `made_by`, else by whoever `props` are.
    pub fn new(
        record: &WorkspaceRecord,
        says: Says,
        made_by: Option<&str>,
        props: &InteractionProps,
    ) -> Self {
        Self::about(of_record(record), says, made_by, props)
    }

    /// [`Self::new`], of a record or a resource: its type ([`WorkspaceEventType::as_str`], or the
    /// table of a resource), its project and its id.
    pub(crate) fn about(
        (record_type, project_id, record_id): (&str, &str, &str),
        says: Says,
        made_by: Option<&str>,
        props: &InteractionProps,
    ) -> Self {
        let made_by = [made_by, props.user_id.as_deref()]
            .into_iter()
            .flatten()
            .find(|user_id| !user_id.is_empty());
        let line = Line {
            id: Uuid::now_v7(),
            record_type: record_type.to_string(),
            record_id: record_id.to_string(),
            project_id: project_id.to_string(),
            changed_at: Utc::now(),
            committed_at: None,
            user_id: made_by.map(str::to_string),
            api_key_id: props.api_key_id.clone(),
            api_key_name: props.api_key_name.clone(),
            says,
        };
        Self {
            job: line.job(),
            line,
            since: Instant::now(),
        }
    }

    /// The job to queue with the change, in the transaction that saves it.
    pub fn job(&self) -> JobWithRecord {
        self.job.clone()
    }

    fn with_committed_at(&self, at: DateTime<Utc>) -> Line {
        let mut line = self.line.clone();
        line.changed_at = at;
        line.committed_at = Some(at);
        line
    }

    /// Writes the line now that its change is saved, and tells the record's channels. What cannot
    /// be done now, its job does.
    pub async fn tell(&self, service: &PgService, feeds: &RecordFeeds) {
        self.tell_at(service, feeds, None).await;
    }

    async fn tell_at(
        &self,
        service: &PgService,
        feeds: &RecordFeeds,
        committed_at: Option<DateTime<Utc>>,
    ) {
        let pool = service.primary_pool();
        if pool.is_some() && self.since.elapsed() > BEGUN_WITHIN {
            return;
        }
        let line = committed_at.map(|at| self.with_committed_at(at));
        let line = line.as_ref().unwrap_or(&self.line);
        let kept = pool.map(|pool| keep_job(pool, &self.job));
        let told = Box::pin(feeds.tell_line(service, line, false)).await;
        drop(kept);
        let is_left = matches!(&told, Err(error) if !error.is_refusal());
        if let Err(error) = told {
            tracing::error!(
                record_id = %self.line.record_id,
                record_type = %self.line.record_type,
                is_left,
                %error,
                "what a change owes its record's feed could not be written"
            );
        }
        match pool {
            Some(pool) if is_left => {
                if let Err(error) = self.job.let_go(pool).await {
                    // It runs by itself in a minute.
                    tracing::debug!(%error, "the job of a line could not be let go");
                }
            }
            Some(pool) => take_back(pool, &self.job).await,
            None => {}
        }
    }

    /// Takes the line back: the change was not made after all, or another write made it.
    pub async fn withdraw(&self, service: &PgService) {
        if let Some(pool) = service.primary_pool() {
            take_back(pool, &self.job).await;
        }
    }
}

/// What a line of `record` is about ([`OwedLine::about`]).
fn of_record(record: &WorkspaceRecord) -> (&str, &str, &str) {
    (
        record.event_type.as_str(),
        record.project_id.as_str(),
        record.id.as_str(),
    )
}

/// Takes the `job` of a written line off its queue. One that stayed there would post the line's
/// message a second time, so it is tried again behind the caller.
async fn take_back(pool: &PgPool, job: &JobWithRecord) {
    let Err(error) = job.take_back(pool).await else {
        return;
    };
    let code = error.as_database_error().and_then(|error| error.code());
    // The database of a unit test may have no table of jobs.
    if code.as_deref() == Some(NO_SUCH_TABLE) {
        return;
    }
    let (pool, job) = (pool.clone(), job.clone());
    in_background(async move {
        let what = "taking back the job of a written line";
        if let Err(error) = until_it_works(what, || job.take_back(&pool)).await {
            tracing::warn!(job = %job.idempotency_key, %error, "the job of a written line stays");
        }
    })
    .await;
}

/// The lines an update owes the feeds of the records it writes, by the id of each.
#[derive(Debug, Default)]
pub struct OwedLines {
    lines: HashMap<Uuid, Vec<OwedLine>>,
    committed_at: Mutex<HashMap<Uuid, DateTime<Utc>>>,
}

impl OwedLines {
    /// What an update that writes the columns `written` of records of the kind `kind` owes their
    /// feeds: for each, a line of what the update changes of it. `before` are the records as
    /// [`select_to_tell`] read them for these columns.
    pub fn of_edits(
        kind: WorkspaceEventType,
        written: &PgRow,
        before: &[PgRow],
        props: &InteractionProps,
    ) -> Self {
        let mut owed = Self::default();
        if select_to_tell(kind, written).is_none() {
            return owed;
        }
        let written = carried_written(kind, written);
        for row in before {
            let record = WorkspaceRecord::new(id_of(row, "projectId"), kind, id_of(row, "_id"));
            let says = Says::Edited {
                written: written.clone(),
                before: row.clone(),
            };
            owed.add(&record, says, props);
        }
        owed
    }

    /// Adds a line of `record`, one of those the update writes.
    pub fn add(&mut self, record: &WorkspaceRecord, says: Says, props: &InteractionProps) {
        self.push(of_record(record), says, props);
    }

    /// Adds a line of what the update changes of a resource, the row `before` of `table`, in the
    /// columns `written`. One of no project has no feed.
    pub(crate) fn add_edit_of_resource(
        &mut self,
        table: &str,
        written: &[&str],
        before: &PgRow,
        props: &InteractionProps,
    ) {
        let (project_id, record_id) = (id_of(before, "projectId"), id_of(before, "_id"));
        if project_id.is_empty() {
            return;
        }
        let names = written.iter().map(|column| (*column).to_string());
        let says = Says::Edited {
            written: names.map(|column| (column, Value::Null)).collect(),
            before: before.clone(),
        };
        self.push((table, &project_id, &record_id), says, props);
    }

    fn push(&mut self, about: (&str, &str, &str), says: Says, props: &InteractionProps) {
        if let Ok(id) = Uuid::parse_str(about.2) {
            let line = OwedLine::about(about, says, None, props);
            self.lines.entry(id).or_default().push(line);
        }
    }

    /// Has `update_by` queue the job of each line with the record it is of.
    pub fn queue_with(self, update_by: &mut UpdateBy) -> Arc<Self> {
        let owed = Arc::new(self);
        if !owed.lines.is_empty() {
            update_by.writes.push(Arc::<Self>::clone(&owed));
        }
        owed
    }

    /// Writes the lines of the record `id` now that the update has written it ([`OwedLine::tell`]).
    pub async fn tell(&self, service: &PgService, feeds: &RecordFeeds, id: &str) {
        let Ok(uuid) = Uuid::parse_str(id) else {
            return;
        };
        let committed_at = self
            .committed_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&uuid)
            .copied();
        let lines = self.lines.get(&uuid);
        for line in lines.into_iter().flatten() {
            line.tell_at(service, feeds, committed_at).await;
        }
    }
}

#[async_trait]
impl WritesWithRecord for OwedLines {
    fn columns(&self) -> &'static [&'static str] {
        &["_id", "updatedAt"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let id = Uuid::parse_str(&id_of(after, "_id")).ok();
        let updated_at = moment(after, "updatedAt");
        if let (Some(id), Some(at)) = (id, updated_at) {
            self.committed_at
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(id, at);
        }
        let lines = id.and_then(|id| self.lines.get(&id));
        for line in lines.into_iter().flatten() {
            let job = match updated_at {
                Some(at) => line.with_committed_at(at).job(),
                None => line.job.clone(),
            };
            job.write(connection, before, after).await?;
        }
        Ok(())
    }
}

impl RecordFeeds {
    /// Writes the line its job is `told` of, which the server that made the change did not get to.
    /// An error says that another try may write it. A line that is refused, as its record is gone,
    /// is given up.
    pub async fn write_owed_line(&self, service: &PgService, told: &Value) -> Result<(), DbError> {
        let line: Line = match serde_json::from_value(told.clone()) {
            Ok(line) => line,
            Err(error) => {
                tracing::error!(%error, "a line owed to a record's feed cannot be read");
                return Ok(());
            }
        };
        match self.tell_line(service, &line, true).await {
            Err(error) if error.is_refusal() => {
                tracing::warn!(
                    record_id = %line.record_id,
                    record_type = %line.record_type,
                    %error,
                    "a line owed to a record's feed is given up"
                );
                Ok(())
            }
            told => told,
        }
    }

    /// Writes `line` in its record's feed and tells the record's channels. `is_late` for a line
    /// that its job writes.
    async fn tell_line(
        &self,
        service: &PgService,
        line: &Line,
        is_late: bool,
    ) -> Result<(), DbError> {
        let Some(record) = line.record() else {
            return self.tell_of_resource(service, line, is_late).await;
        };
        let props = line.made_by();
        let entry = match &line.says {
            Says::Edited { written, before } => {
                self.edited_entry(service, &record, (written, before), &props, is_late)
                    .await?
            }
            Says::EditedAs { markdown } => edited_as(record.event_type, markdown, &props),
            Says::PostmortemNote { has_note } => Some(
                self.postmortem_note_entry(service, &record, *has_note, &props)
                    .await?,
            ),
            Says::Owner {
                kind,
                id,
                is_removed,
            } => {
                let owner = (*kind, id.as_str());
                self.owner_entry(service, &record, owner, *is_removed, &props)
                    .await?
            }
        };
        let Some(mut entry) = entry else {
            return Ok(());
        };
        if let Some(committed_at) = line.committed_at {
            entry = entry.at(committed_at);
        } else if is_late {
            entry = entry.at(line.changed_at);
        }
        self.write_checked(service, &record, entry.with_id(line.id))
            .await
            .map(drop)
    }

    /// Writes `line` in the feed of a resource, which has no channels.
    async fn tell_of_resource(
        &self,
        service: &PgService,
        line: &Line,
        is_late: bool,
    ) -> Result<(), DbError> {
        let Some(resource) = OwnedResource::of(&line.record_type) else {
            let kind = &line.record_type;
            return Err(DbError::BadData(format!("Records of {kind} have no feed.")));
        };
        let item = match &line.says {
            Says::Edited { written, before } => {
                match ResourceFeedHooks::of(resource.table, &self.dashboard_url) {
                    Some(hooks) => {
                        hooks
                            .edited_line(service, &line.record_id, (written, before))
                            .await?
                    }
                    None => None,
                }
            }
            Says::Owner {
                kind,
                id,
                is_removed,
            } => {
                let about = (line.project_id.as_str(), line.record_id.as_str());
                let owner = (*kind, id.as_str());
                resource
                    .owner_line(service, &self.dashboard_url, about, owner, *is_removed)
                    .await?
            }
            Says::EditedAs { .. } | Says::PostmortemNote { .. } => None,
        };
        let Some(item) = item else {
            return Ok(());
        };
        let posted_at = line
            .committed_at
            .or_else(|| is_late.then_some(line.changed_at))
            .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true));
        let item = FeedItem {
            user_id: line.user_id.clone(),
            posted_at,
            ..item
        };
        try_create_feed_item_as(service, resource.feed, line.id, item)
            .await
            .map(drop)
    }

    /// What a record's feed says, and its channels hear, of an owner added to it or removed from
    /// it; none for an owner nobody can name.
    async fn owner_entry(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        (kind, id): (OwnerKind, &str),
        is_removed: bool,
        props: &InteractionProps,
    ) -> Result<Option<RecordEntry>, DbError> {
        let (named, fact) = match kind {
            OwnerKind::User => {
                let project = Some(record.project_id.as_str());
                let user = user_markdown(service, &self.dashboard_url, id, project).await?;
                (user, card_facts::owner_user(id))
            }
            OwnerKind::Team => {
                let team = team_name(service, id).await?.unwrap_or_default();
                (text_markdown(&team), card_facts::owner_team(id))
            }
        };
        if named.is_empty() {
            return Ok(None);
        }
        let name = self.name(service, record).await?.markdown();
        let said = owner_changed(kind, is_removed, MarkdownArg::Markdown(&named), &name);
        let entry = if is_removed {
            RecordEntry::new(kind.removed_event_type(), said).color(RED_500)
        } else {
            let event_type = kind.added_event_type();
            let entry = RecordEntry::new(event_type, said).color(GRAY_500);
            if is_shown_on_card(record.event_type, event_type) {
                entry.shown_on_card_as(vec![fact])
            } else {
                entry
            }
        };
        Ok(Some(entry.made_by(None, props).posted_with_author()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(row: Value) -> PgRow {
        row.as_object().cloned().unwrap_or_default()
    }

    /// A job is told what its edit changes, and nothing else the record holds.
    #[test]
    fn a_job_is_told_what_its_edit_changes() -> Result<(), Box<dyn std::error::Error>> {
        let id = "4b9d3f6e-0f5c-4d0a-9d1e-2f6a7c8b9d01";
        let project_id = "7c1d3f6e-0f5c-4d0a-9d1e-2f6a7c8b9d02";
        let before = row(json!({
            "_id": id, "projectId": project_id, "title": "Checkout down", "rootCause": "Unknown",
            "incidentSeverity": { "_id": "a", "name": "Minor" },
            "labels": [{ "_id": "b", "name": "Web" }],
        }));
        let written = row(json!({ "title": "Checkout slow", "incidentSeverityId": "c" }));
        let props = InteractionProps {
            user_id: Some("d".to_string()),
            ..InteractionProps::default()
        };
        let owed = OwedLines::of_edits(
            WorkspaceEventType::Incident,
            &written,
            std::slice::from_ref(&before),
            &props,
        );
        let lines = owed.lines.get(&Uuid::parse_str(id)?).ok_or("no line")?;
        assert_eq!(lines.len(), 1);
        let job = lines[0].job();
        assert_eq!(job.payload["jobName"], RECORD_LINE_OWED_JOB);
        let told = &job.payload["data"];
        assert_eq!(told["projectId"], project_id);
        assert_eq!(told["userId"], "d");
        assert_eq!(
            told["says"],
            json!({ "edited": {
                "written": { "title": null, "incidentSeverityId": "c" },
                "before": {
                    "title": "Checkout down", "incidentSeverity": { "_id": "a", "name": "Minor" }
                },
            } })
        );
        let line: Line = serde_json::from_value(told.clone())?;
        let record = line.record().ok_or("no record")?;
        assert_eq!(record.event_type, WorkspaceEventType::Incident);
        assert_eq!(line.made_by(), props);
        assert_eq!(line.committed_at, None);

        // Stamping the committed Postgres `updatedAt` carries it into the queued job payload.
        let committed_at =
            DateTime::parse_from_rfc3339("2026-12-27T11:30:00.123Z")?.with_timezone(&Utc);
        let stamped = lines[0].with_committed_at(committed_at).job();
        assert_eq!(stamped.idempotency_key, job.idempotency_key);
        let stamped_line: Line = serde_json::from_value(stamped.payload["data"].clone())?;
        assert_eq!(stamped_line.changed_at, committed_at);
        assert_eq!(stamped_line.committed_at, Some(committed_at));
        Ok(())
    }

    /// An edit of what no line tells of owes none, and a line of an incident's postmortem or of an
    /// owner reads as it was written.
    #[test]
    fn a_line_says_only_what_is_told() -> Result<(), Box<dyn std::error::Error>> {
        let id = "4b9d3f6e-0f5c-4d0a-9d1e-2f6a7c8b9d01";
        let before = [row(json!({ "_id": id, "projectId": id }))];
        let props = InteractionProps::default();
        let kind = WorkspaceEventType::Incident;
        let untold = row(json!({ "enableReminders": true }));
        let mut owed = OwedLines::of_edits(kind, &untold, &before, &props);
        assert!(owed.lines.is_empty());
        let record = WorkspaceRecord::new(id, kind, id);
        owed.add(&record, Says::PostmortemNote { has_note: true }, &props);
        let says = Says::Owner {
            kind: OwnerKind::Team,
            id: "e".to_string(),
            is_removed: true,
        };
        owed.add(&record, says, &props);
        let told: Vec<Value> = (owed.lines.values().flatten())
            .map(|line| line.job().payload["data"]["says"].clone())
            .collect();
        assert_eq!(
            told,
            [
                json!({ "postmortemNote": { "hasNote": true } }),
                json!({ "owner": { "kind": "team", "id": "e", "isRemoved": true } }),
            ]
        );
        for says in told {
            serde_json::from_value::<Says>(says)?;
        }
        Ok(())
    }
}
