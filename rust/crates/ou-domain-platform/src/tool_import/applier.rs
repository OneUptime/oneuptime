//! Making what the person chose (`ToolImportApplier`): every record through
//! the same create every API request goes through - its checks, its hooks,
//! as the person who started the import - kind by kind, so what a record
//! names (people for a team, teams and schedules for a policy) is made
//! first. Each record made is remembered in `ToolImportRecord`, first as
//! unfinished, so an import that stops part way is not done twice nor
//! claimed as done. Nothing is reported "Created" that was not made.

use super::planner::normalize_import_name;
use super::schedule_rules::{
    group_rotations_into_schedules, group_schedule_name, group_source_id, group_source_id_key,
    is_group_source_id_of, layer_columns, resolve_imported_timezone,
};
use super::types::{
    note, note_with, ImportedPolicyLevel, NoteCode, NoteValue, ToolImportAction, ToolImportNote,
    ToolImportOutcome, ToolImportPlan, ToolImportPlanItem, ToolImportReport, ToolImportReportItem,
    ToolImportResourceKind as Kind, ToolImportSnapshot, ToolImportSource,
    TOOL_IMPORT_MAX_LEVELS_PER_POLICY, TOOL_IMPORT_MAX_NAME_LENGTH,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::hooks::CreateBy;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// What the TeamMember create says of someone invited already
/// (`Errors.TeamMemberService.ALREADY_INVITED`).
pub const ALREADY_INVITED_MESSAGE: &str = "This user has already been invited to this team.";
const MAX_ERROR_LENGTH: usize = 500;
const FREE_NAME_ATTEMPTS: usize = 10;

/// Told how far the import is; answers `false` once the run was stopped
/// (cancelled, or failed by the sweep), and the import stops.
#[async_trait]
pub trait ApplyProgress: Send + Sync {
    /// `done` of `total` made, `kind` being made.
    async fn progress(&self, done: u64, total: u64, kind: Option<Kind>) -> bool;
}

/// Why an import stopped before its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyStop {
    /// The run is no longer importing (cancelled or failed): what was made is kept.
    Stopped,
    /// A write the import itself needs failed.
    Failed(String),
}

/// What an import is given (`ToolImportApplyInput`).
pub struct ApplyInput<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The primary database, for the import's own bookkeeping.
    pub pool: &'a PgPool,
    /// The person, as every create is made.
    pub props: InteractionProps,
    /// The project.
    pub project_id: String,
    /// The run.
    pub run_id: String,
    /// The tool.
    pub source: ToolImportSource,
    /// What was read.
    pub snapshot: &'a ToolImportSnapshot,
    /// The plan, worked out again just now.
    pub plan: &'a ToolImportPlan,
    /// The keys ticked.
    pub selected_keys: HashSet<String>,
    /// The team new people are invited to.
    pub invite_team_id: Option<String>,
    /// On the Free plan, a policy keeps one level.
    pub is_limited_to_one_level_per_policy: bool,
    /// Now, for the layers' times.
    pub now: DateTime<Utc>,
    /// Told how far it is.
    pub progress: Option<&'a dyn ApplyProgress>,
}

impl std::fmt::Debug for ApplyInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApplyInput")
            .field("project_id", &self.project_id)
            .field("run_id", &self.run_id)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
struct RecordRow {
    id: String,
    kind: Kind,
    source_id: String,
    record_id: String,
    is_complete: bool,
    run_id: Option<String>,
}

/// `toErrorMessage`.
pub fn to_error_message(message: &str) -> String {
    let trimmed = if message.trim().is_empty() {
        "Something went wrong."
    } else {
        message.trim()
    };
    if trimmed.chars().count() > MAX_ERROR_LENGTH {
        format!(
            "{}…",
            trimmed
                .chars()
                .take(MAX_ERROR_LENGTH - 1)
                .collect::<String>()
        )
    } else {
        trimmed.to_string()
    }
}

/// `getNumberedName`.
pub fn numbered_name(name: &str, number: usize, max_length: usize) -> String {
    if number <= 1 {
        return name.to_string();
    }
    let suffix = format!(" {number}");
    let base = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let base_length = base.chars().count();
    let suffix_length = suffix.chars().count();
    if base_length + suffix_length <= max_length {
        return format!("{base}{suffix}");
    }
    let keep = max_length.saturating_sub(suffix_length).max(1);
    format!(
        "{}{suffix}",
        base.chars().take(keep).collect::<String>().trim()
    )
}

fn id_of(record: &Map<String, Value>, key: &str) -> Option<String> {
    match record.get(key)? {
        Value::String(id) => Some(id.clone()),
        Value::Object(wrapped) => wrapped
            .get("value")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        _ => None,
    }
}

fn database_error(error: &sqlx::Error) -> ApplyStop {
    ApplyStop::Failed(error.to_string())
}

fn uuid(id: &str) -> Result<Uuid, ApplyStop> {
    Uuid::parse_str(id).map_err(|error| ApplyStop::Failed(error.to_string()))
}

fn pages_someone(level: &ResolvedLevel) -> bool {
    !level.user_ids.is_empty() || !level.team_ids.is_empty() || !level.schedule_ids.is_empty()
}

struct ResolvedLevel {
    level: ImportedPolicyLevel,
    position: usize,
    notes: Vec<ToolImportNote>,
    user_ids: Vec<String>,
    team_ids: Vec<String>,
    schedule_ids: Vec<String>,
}

/// What failed while making one item: its message for the report, or the stop of the whole run.
enum ItemError {
    Failed(String),
    Stop(ApplyStop),
}

impl From<DbError> for ItemError {
    fn from(error: DbError) -> Self {
        Self::Failed(error.to_string())
    }
}

impl From<ApplyStop> for ItemError {
    fn from(stop: ApplyStop) -> Self {
        Self::Stop(stop)
    }
}

/// `ToolImportApplier.apply`: makes what was chosen and reports on every item of the plan.
pub async fn apply(input: ApplyInput<'_>) -> Result<ToolImportReport, ApplyStop> {
    let mut run = ApplyRun {
        records: read_records(input.pool, &input.project_id, input.source).await?,
        input,
        report_items: HashMap::new(),
        resolved: HashMap::new(),
        done: 0,
        total: 0,
    };
    for item in &run.input.plan.items {
        if matches!(
            item.action,
            ToolImportAction::Match | ToolImportAction::AlreadyImported
        ) {
            if let Some(existing) = &item.existing_record_id {
                let mut ids = vec![existing.clone()];
                ids.extend(item.additional_record_ids.clone().unwrap_or_default());
                run.resolve(item.kind, &item.source_id, &ids);
            }
        }
        if run.is_to_do(item) {
            run.total += 1;
        }
    }
    run.report_progress(None).await?;
    for kind in Kind::ORDER {
        let items: Vec<ToolImportPlanItem> = run
            .input
            .plan
            .items
            .iter()
            .filter(|item| item.kind == kind)
            .cloned()
            .collect();
        for item in items {
            run.apply_item(&item).await?;
        }
    }
    let items = run
        .input
        .plan
        .items
        .iter()
        .filter_map(|item| run.report_items.remove(&item.key))
        .collect();
    Ok(ToolImportReport { items })
}

async fn read_records(
    pool: &PgPool,
    project_id: &str,
    source: ToolImportSource,
) -> Result<Vec<RecordRow>, ApplyStop> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS id, "kind", "sourceId", "recordId"::text AS record_id,
                  "isComplete", "toolImportRunId"::text AS run_id
             FROM "ToolImportRecord"
            WHERE "projectId" = $1 AND "source" = $2 AND "deletedAt" IS NULL
            ORDER BY "_id""#,
    )
    .bind(uuid(project_id)?)
    .bind(source.as_str())
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            Some(RecordRow {
                id: row.try_get("id").ok()?,
                kind: Kind::parse(&row.try_get::<String, _>("kind").ok()?)?,
                source_id: row.try_get("sourceId").ok()?,
                record_id: row.try_get("record_id").ok()?,
                is_complete: row.try_get::<Option<bool>, _>("isComplete").ok().flatten()
                    != Some(false),
                run_id: row.try_get("run_id").ok().flatten(),
            })
        })
        .collect())
}

struct ApplyRun<'a> {
    input: ApplyInput<'a>,
    records: Vec<RecordRow>,
    report_items: HashMap<String, ToolImportReportItem>,
    resolved: HashMap<Kind, HashMap<String, Vec<String>>>,
    done: u64,
    total: u64,
}

impl ApplyRun<'_> {
    fn is_to_do(&self, item: &ToolImportPlanItem) -> bool {
        matches!(
            item.action,
            ToolImportAction::Create | ToolImportAction::Invite
        ) && self.input.selected_keys.contains(&item.key)
    }

    async fn report_progress(&self, kind: Option<Kind>) -> Result<(), ApplyStop> {
        if let Some(progress) = self.input.progress {
            if !progress.progress(self.done, self.total, kind).await {
                return Err(ApplyStop::Stopped);
            }
        }
        Ok(())
    }

    async fn apply_item(&mut self, item: &ToolImportPlanItem) -> Result<(), ApplyStop> {
        match item.action {
            ToolImportAction::Skip => {
                self.report(
                    item,
                    ToolImportOutcome::Skipped,
                    Vec::new(),
                    item.reason.clone(),
                    None,
                    Vec::new(),
                );
                return Ok(());
            }
            ToolImportAction::Match => {
                let mut record_ids: Vec<String> = item.existing_record_id.iter().cloned().collect();
                if record_ids.is_empty() {
                    let first = self
                        .input
                        .plan
                        .items
                        .iter()
                        .find(|candidate| {
                            candidate.kind == item.kind
                                && candidate.key != item.key
                                && item.references.contains(&candidate.key)
                        })
                        .map(|candidate| (candidate.kind, candidate.source_id.clone()));
                    record_ids = first
                        .map(|(kind, id)| self.resolved_ids(kind, &id))
                        .unwrap_or_default();
                    self.resolve(item.kind, &item.source_id, &record_ids);
                }
                self.report(
                    item,
                    ToolImportOutcome::Matched,
                    record_ids,
                    item.reason.clone(),
                    None,
                    Vec::new(),
                );
                return Ok(());
            }
            ToolImportAction::AlreadyImported => {
                let ids = self.resolved_ids(item.kind, &item.source_id);
                self.report(
                    item,
                    ToolImportOutcome::AlreadyImported,
                    ids,
                    item.reason.clone(),
                    None,
                    Vec::new(),
                );
                return Ok(());
            }
            ToolImportAction::Create | ToolImportAction::Invite => {}
        }
        if !self.input.selected_keys.contains(&item.key) {
            self.report(
                item,
                ToolImportOutcome::Skipped,
                Vec::new(),
                Some(note(NoteCode::NotSelected)),
                None,
                Vec::new(),
            );
            return Ok(());
        }
        self.report_progress(Some(item.kind)).await?;
        let outcome = match self.resume_if_recorded(item).await {
            Ok(true) => Ok(()),
            Ok(false) => self.create(item).await,
            Err(error) => Err(error),
        };
        match outcome {
            Ok(()) => {}
            Err(ItemError::Failed(message)) => {
                self.report(
                    item,
                    ToolImportOutcome::Failed,
                    Vec::new(),
                    None,
                    Some(message),
                    Vec::new(),
                );
            }
            Err(ItemError::Stop(stop)) => return Err(stop),
        }
        self.done += 1;
        self.report_progress(Some(item.kind)).await
    }

    async fn resume_if_recorded(&mut self, item: &ToolImportPlanItem) -> Result<bool, ItemError> {
        let matching: Vec<RecordRow> = self
            .records
            .iter()
            .filter(|record| {
                record.kind == item.kind
                    && if item.kind == Kind::OnCallSchedule {
                        group_source_id_key(&record.source_id) == item.source_id
                            && is_group_source_id_of(&record.source_id, &item.source_id)
                    } else {
                        record.source_id == item.source_id
                    }
            })
            .cloned()
            .collect();
        if matching.is_empty() {
            return Ok(false);
        }
        let record_ids: Vec<String> = matching
            .iter()
            .map(|record| record.record_id.clone())
            .collect();
        let is_from_this_run = matching
            .iter()
            .all(|record| record.run_id.as_deref() == Some(self.input.run_id.as_str()));
        if !is_from_this_run {
            for record in &matching {
                sqlx::query(r#"DELETE FROM "ToolImportRecord" WHERE "_id" = $1"#)
                    .bind(uuid(&record.id)?)
                    .execute(self.input.pool)
                    .await
                    .map_err(|error| database_error(&error))?;
            }
            let ids: HashSet<String> = matching.iter().map(|record| record.id.clone()).collect();
            self.records.retain(|record| !ids.contains(&record.id));
            return Ok(false);
        }
        if matching.iter().any(|record| !record.is_complete) {
            self.report(
                item,
                ToolImportOutcome::Failed,
                record_ids,
                Some(note(NoteCode::StoppedPartWay)),
                None,
                Vec::new(),
            );
            return Ok(true);
        }
        self.resolve(item.kind, &item.source_id, &record_ids);
        let outcome = if item.kind == Kind::Person {
            ToolImportOutcome::Invited
        } else {
            ToolImportOutcome::Created
        };
        self.report(item, outcome, record_ids, None, None, Vec::new());
        Ok(true)
    }

    async fn create(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        match item.kind {
            Kind::Person => self.invite_person(item).await,
            Kind::Team => self.create_team(item).await,
            Kind::Service => self.create_service(item).await,
            Kind::OnCallSchedule => self.create_schedule(item).await,
            Kind::OnCallPolicy => self.create_policy(item).await,
            other => Err(ItemError::Failed(format!(
                "OneUptime cannot import a {} yet. Importing it is tracked in {}.",
                other.as_str(),
                super::adapters::NOT_PORTED_ISSUE
            ))),
        }
    }

    // ---- Creating through the API's own path.

    async fn create_record(
        &self,
        table: &str,
        data: Map<String, Value>,
        misc: Map<String, Value>,
    ) -> Result<(String, Vec<String>), DbError> {
        let Some(descriptor) = find_table(table) else {
            return Err(DbError::BadData(format!(
                "{table} is not a table OneUptime has."
            )));
        };
        let mut create_by = CreateBy::new(data, self.input.props.clone());
        create_by.misc_data_props = misc;
        let created = self
            .input
            .service
            .create_with(descriptor, create_by)
            .await?;
        let id = id_of(&created.record, "_id")
            .ok_or_else(|| DbError::Database(format!("The new {table} has no id.")))?;
        Ok((id, created.fields_left_out))
    }

    fn base(&self) -> Map<String, Value> {
        let mut data = Map::new();
        data.insert("projectId".into(), json!(self.input.project_id));
        data
    }

    /// `createWithFreeName`: `name`, else `name 2`, `name 3`... when a name is taken.
    async fn create_named(
        &self,
        table: &str,
        name: &str,
        data: Map<String, Value>,
        notes: &mut Vec<ToolImportNote>,
    ) -> Result<(String, String), DbError> {
        let mut number = 1;
        loop {
            let candidate = numbered_name(name, number, TOOL_IMPORT_MAX_NAME_LENGTH);
            let mut attempt = data.clone();
            attempt.insert("name".into(), json!(candidate));
            match self.create_record(table, attempt, Map::new()).await {
                Ok((id, _)) => {
                    if candidate != name {
                        notes.push(note_with(
                            NoteCode::NameNumbered,
                            [("name", NoteValue::from(&candidate))],
                        ));
                    }
                    return Ok((id, candidate));
                }
                Err(DbError::NameTaken { .. }) if number < FREE_NAME_ATTEMPTS => number += 1,
                Err(error) => return Err(error),
            }
        }
    }

    /// `addPart`: a part that could not be added is a note, not a failure of the whole.
    async fn add_part(
        &self,
        notes: &mut Vec<ToolImportNote>,
        name: &str,
        table: &str,
        data: Map<String, Value>,
    ) {
        if let Err(error) = self.create_owner_or_part(table, data).await {
            notes.push(note_with(
                NoteCode::PartNotAdded,
                [
                    ("name", NoteValue::from(name)),
                    (
                        "error",
                        NoteValue::from(to_error_message(&error.to_string())),
                    ),
                ],
            ));
        }
    }

    async fn create_owner_or_part(
        &self,
        table: &str,
        data: Map<String, Value>,
    ) -> Result<(), DbError> {
        let marks_owner_told = data.contains_key("isOwnerNotified");
        let (id, left_out) = self.create_record(table, data, Map::new()).await?;
        // `markImportedOwnerTold`: an owner added by an import is not told of
        // it, as a person adding owners one by one would not want a message
        // for each; the column is the server's, so it is set as the server.
        if marks_owner_told && left_out.iter().any(|field| field == "isOwnerNotified") {
            let sql = format!(r#"UPDATE "{table}" SET "isOwnerNotified" = true WHERE "_id" = $1"#);
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(Uuid::parse_str(&id).map_err(|error| DbError::BadData(error.to_string()))?)
                .execute(self.input.pool)
                .await
                .map_err(|error| DbError::Database(error.to_string()))?;
        }
        Ok(())
    }

    // ---- The import's own bookkeeping.

    async fn remember(
        &mut self,
        item: &ToolImportPlanItem,
        record_id: &str,
        is_complete: bool,
        source_id: Option<String>,
        name: Option<&str>,
    ) -> Result<String, ApplyStop> {
        let id = Uuid::new_v4();
        let source_id = source_id.unwrap_or_else(|| item.source_id.clone());
        let name: String = name
            .unwrap_or(&item.name)
            .chars()
            .take(TOOL_IMPORT_MAX_NAME_LENGTH)
            .collect();
        sqlx::query(
            r#"INSERT INTO "ToolImportRecord"
                   ("_id", "createdAt", "updatedAt", "version", "projectId", "source", "kind",
                    "sourceId", "recordId", "name", "isComplete", "toolImportRunId", "createdByActorType")
               VALUES ($1, now(), now(), 1, $2, $3, $4, $5, $6, $7, $8, $9, 'System')"#,
        )
        .bind(id)
        .bind(uuid(&self.input.project_id)?)
        .bind(self.input.source.as_str())
        .bind(item.kind.as_str())
        .bind(&source_id)
        .bind(uuid(record_id)?)
        .bind(&name)
        .bind(is_complete)
        .bind(uuid(&self.input.run_id)?)
        .execute(self.input.pool)
        .await
        .map_err(|error| database_error(&error))?;
        self.records.push(RecordRow {
            id: id.to_string(),
            kind: item.kind,
            source_id,
            record_id: record_id.to_string(),
            is_complete,
            run_id: Some(self.input.run_id.clone()),
        });
        Ok(id.to_string())
    }

    async fn complete(&mut self, record: &str) -> Result<(), ApplyStop> {
        sqlx::query(r#"UPDATE "ToolImportRecord" SET "isComplete" = true, "updatedAt" = now() WHERE "_id" = $1"#)
            .bind(uuid(record)?)
            .execute(self.input.pool)
            .await
            .map_err(|error| database_error(&error))?;
        if let Some(row) = self.records.iter_mut().find(|row| row.id == record) {
            row.is_complete = true;
        }
        Ok(())
    }

    fn resolve(&mut self, kind: Kind, source_id: &str, record_ids: &[String]) {
        let existing = self
            .resolved
            .entry(kind)
            .or_default()
            .entry(source_id.to_string())
            .or_default();
        for id in record_ids {
            if !existing.contains(id) {
                existing.push(id.clone());
            }
        }
    }

    fn resolved_ids(&self, kind: Kind, source_id: &str) -> Vec<String> {
        self.resolved
            .get(&kind)
            .and_then(|by_id| by_id.get(source_id))
            .cloned()
            .unwrap_or_default()
    }

    fn report(
        &mut self,
        item: &ToolImportPlanItem,
        outcome: ToolImportOutcome,
        record_ids: Vec<String>,
        reason: Option<ToolImportNote>,
        error: Option<String>,
        extra_notes: Vec<ToolImportNote>,
    ) {
        let mut notes = item.notes.clone();
        notes.extend(extra_notes);
        self.report_items.insert(
            item.key.clone(),
            ToolImportReportItem {
                key: item.key.clone(),
                kind: item.kind,
                source_id: item.source_id.clone(),
                name: item.name.clone(),
                outcome,
                record_ids,
                reason,
                notes,
                error: error.map(|message| to_error_message(&message)),
            },
        );
    }

    fn person_name(&self, person_id: &str) -> String {
        self.input
            .snapshot
            .people
            .iter()
            .find(|person| person.source_id == person_id)
            .map_or_else(
                || person_id.to_string(),
                |person| person.email.clone().unwrap_or_else(|| person.name.clone()),
            )
    }

    fn team_name(&self, team_id: &str) -> String {
        self.input
            .snapshot
            .teams
            .iter()
            .find(|team| team.source_id == team_id)
            .map_or_else(|| team_id.to_string(), |team| team.name.clone())
    }

    fn schedule_name(&self, schedule_id: &str) -> String {
        self.input
            .snapshot
            .schedules
            .iter()
            .find(|schedule| schedule.source_id == schedule_id)
            .map_or_else(|| schedule_id.to_string(), |schedule| schedule.name.clone())
    }

    fn person_left_out(&self, person_id: &str) -> ToolImportNote {
        note_with(
            NoteCode::PersonLeftOut,
            [("name", NoteValue::from(self.person_name(person_id)))],
        )
    }

    fn resolve_targets(
        &self,
        kind: Kind,
        source_ids: &[String],
        notes: &mut Vec<ToolImportNote>,
    ) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for source_id in source_ids {
            let resolved = self.resolved_ids(kind, source_id);
            if resolved.is_empty() {
                let left_out = match kind {
                    Kind::Person => self.person_left_out(source_id),
                    Kind::Team => note_with(
                        NoteCode::TeamLeftOut,
                        [("name", NoteValue::from(self.team_name(source_id)))],
                    ),
                    _ => note_with(
                        NoteCode::ScheduleLeftOut,
                        [("name", NoteValue::from(self.schedule_name(source_id)))],
                    ),
                };
                if !notes.contains(&left_out) {
                    notes.push(left_out);
                }
                continue;
            }
            for id in resolved {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        ids
    }

    fn resolve_owner_teams(
        &self,
        team_source_ids: &[String],
        notes: &mut Vec<ToolImportNote>,
    ) -> Vec<(String, String)> {
        let mut teams = Vec::new();
        for source_id in team_source_ids {
            let ids = self.resolved_ids(Kind::Team, source_id);
            let Some(first) = ids.first() else {
                if self
                    .input
                    .snapshot
                    .teams
                    .iter()
                    .any(|team| &team.source_id == source_id)
                {
                    notes.push(note_with(
                        NoteCode::TeamLeftOut,
                        [("name", NoteValue::from(self.team_name(source_id)))],
                    ));
                }
                continue;
            };
            teams.push((first.clone(), self.team_name(source_id)));
        }
        teams
    }

    // ---- Each kind.

    async fn invite_person(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        let person = self
            .input
            .snapshot
            .people
            .iter()
            .find(|person| person.source_id == item.source_id)
            .cloned();
        let Some((person, email)) =
            person.and_then(|person| person.email.clone().map(|email| (person, email)))
        else {
            self.report(
                item,
                ToolImportOutcome::Skipped,
                Vec::new(),
                Some(note(NoteCode::PersonNoEmail)),
                None,
                Vec::new(),
            );
            return Ok(());
        };
        let Some(invite_team_id) = self.input.invite_team_id.clone() else {
            self.report(
                item,
                ToolImportOutcome::Skipped,
                Vec::new(),
                Some(note(NoteCode::PersonNotInvited)),
                None,
                Vec::new(),
            );
            return Ok(());
        };
        let mut data = self.base();
        data.insert("teamId".into(), json!(invite_team_id));
        let mut misc = Map::new();
        misc.insert("email".into(), json!(email));
        misc.insert("name".into(), json!(person.name));
        let user_id = match self.create_member(data, misc).await {
            Ok(user_id) => user_id,
            Err(error) if error.to_string() == ALREADY_INVITED_MESSAGE => {
                let members =
                    super::state::read_members_by_email(self.input.pool, &self.input.project_id)
                        .await?;
                if let Some(existing) = members.get(&email).cloned() {
                    self.resolve(item.kind, &item.source_id, std::slice::from_ref(&existing));
                    self.report(
                        item,
                        ToolImportOutcome::Matched,
                        vec![existing],
                        Some(note(NoteCode::PersonAlreadyMember)),
                        None,
                        Vec::new(),
                    );
                    return Ok(());
                }
                return Err(ItemError::Failed(error.to_string()));
            }
            Err(error) => return Err(error.into()),
        };
        let Some(user_id) = user_id else {
            return Err(ItemError::Failed(
                "The invitation did not name a user.".to_string(),
            ));
        };
        self.remember(item, &user_id, true, None, None).await?;
        self.resolve(item.kind, &item.source_id, std::slice::from_ref(&user_id));
        self.report(
            item,
            ToolImportOutcome::Invited,
            vec![user_id],
            None,
            None,
            Vec::new(),
        );
        Ok(())
    }

    /// A TeamMember made through its hooks; the user it names.
    async fn create_member(
        &self,
        data: Map<String, Value>,
        misc: Map<String, Value>,
    ) -> Result<Option<String>, DbError> {
        let Some(descriptor) = find_table("TeamMember") else {
            return Err(DbError::BadData(
                "TeamMember is not a table OneUptime has.".into(),
            ));
        };
        let mut create_by = CreateBy::new(data, self.input.props.clone());
        create_by.misc_data_props = misc;
        let created = self
            .input
            .service
            .create_with(descriptor, create_by)
            .await?;
        if let Some(user_id) = id_of(&created.record, "userId") {
            return Ok(Some(user_id));
        }
        // The created row as stored, when the answer leaves the user out.
        let Some(member_id) = id_of(&created.record, "_id") else {
            return Ok(None);
        };
        let row =
            sqlx::query(r#"SELECT "userId"::text AS user_id FROM "TeamMember" WHERE "_id" = $1"#)
                .bind(
                    Uuid::parse_str(&member_id)
                        .map_err(|error| DbError::BadData(error.to_string()))?,
                )
                .fetch_optional(self.input.pool)
                .await
                .map_err(|error| DbError::Database(error.to_string()))?;
        Ok(row.and_then(|row| row.try_get::<Option<String>, _>("user_id").ok().flatten()))
    }

    async fn create_team(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        let Some(source) = self
            .input
            .snapshot
            .teams
            .iter()
            .find(|team| team.source_id == item.source_id)
            .cloned()
        else {
            return Err(ItemError::Failed(format!(
                "{} is no longer in what was read.",
                item.name
            )));
        };
        let mut notes = Vec::new();
        let mut data = self.base();
        if let Some(description) = &source.description {
            data.insert("description".into(), json!(description));
        }
        let (team_id, _) = self
            .create_named("Team", &source.name, data, &mut notes)
            .await?;
        let record = self.remember(item, &team_id, false, None, None).await?;
        for person_id in &source.member_source_ids {
            let user_ids = self.resolved_ids(Kind::Person, person_id);
            if user_ids.is_empty() {
                notes.push(self.person_left_out(person_id));
                continue;
            }
            for user_id in user_ids {
                let mut member = self.base();
                member.insert("teamId".into(), json!(team_id));
                member.insert("userId".into(), json!(user_id));
                if let Err(error) = self.create_member(member, Map::new()).await {
                    notes.push(note_with(
                        NoteCode::PartNotAdded,
                        [
                            ("name", NoteValue::from(self.person_name(person_id))),
                            (
                                "error",
                                NoteValue::from(to_error_message(&error.to_string())),
                            ),
                        ],
                    ));
                }
            }
        }
        self.complete(&record).await?;
        self.resolve(item.kind, &item.source_id, std::slice::from_ref(&team_id));
        self.report(
            item,
            ToolImportOutcome::Created,
            vec![team_id],
            None,
            None,
            notes,
        );
        Ok(())
    }

    async fn create_service(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        let Some(source) = self
            .input
            .snapshot
            .services
            .iter()
            .find(|service| service.source_id == item.source_id)
            .cloned()
        else {
            return Err(ItemError::Failed(format!(
                "{} is no longer in what was read.",
                item.name
            )));
        };
        let mut notes = Vec::new();
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        if let Some(description) = &source.description {
            data.insert("description".into(), json!(description));
        }
        let (service_id, _) = self.create_record("Service", data, Map::new()).await?;
        let record = self.remember(item, &service_id, false, None, None).await?;
        for (team_id, team_name) in
            self.resolve_owner_teams(&source.owner_team_source_ids, &mut notes)
        {
            let mut owner = self.base();
            owner.insert("serviceId".into(), json!(service_id));
            owner.insert("teamId".into(), json!(team_id));
            owner.insert("isOwnerNotified".into(), json!(true));
            self.add_part(&mut notes, &team_name, "ServiceOwnerTeam", owner)
                .await;
        }
        self.complete(&record).await?;
        self.resolve(
            item.kind,
            &item.source_id,
            std::slice::from_ref(&service_id),
        );
        self.report(
            item,
            ToolImportOutcome::Created,
            vec![service_id],
            None,
            None,
            notes,
        );
        Ok(())
    }

    async fn create_schedule(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        let Some(source) = self
            .input
            .snapshot
            .schedules
            .iter()
            .find(|schedule| schedule.source_id == item.source_id)
            .cloned()
        else {
            return Err(ItemError::Failed(format!(
                "{} is no longer in what was read.",
                item.name
            )));
        };
        let mut notes = Vec::new();
        let timezone =
            resolve_imported_timezone(&source.timezone).unwrap_or_else(|| "UTC".to_string());
        let groups = if source.rotations.is_empty() {
            vec![Vec::new()]
        } else {
            group_rotations_into_schedules(&source.rotations)
        };
        let mut schedule_ids: Vec<String> = Vec::new();
        let mut left_out_people: Vec<String> = Vec::new();
        for (group_index, group) in groups.iter().enumerate() {
            let name = group_schedule_name(
                &source.name,
                group_index,
                group,
                &groups,
                TOOL_IMPORT_MAX_NAME_LENGTH,
            );
            let mut data = self.base();
            data.insert("timezone".into(), json!(timezone));
            if let Some(description) = &source.description {
                data.insert("description".into(), json!(description));
            }
            let (schedule_id, made_name) = self
                .create_named("OnCallDutyPolicySchedule", &name, data, &mut notes)
                .await?;
            schedule_ids.push(schedule_id.clone());
            let record = self
                .remember(
                    item,
                    &schedule_id,
                    false,
                    Some(group_source_id(&source.source_id, group_index)),
                    Some(&made_name),
                )
                .await?;
            let mut order = 1;
            for rotation in group {
                let mut user_ids: Vec<String> = Vec::new();
                for person_id in &rotation.participant_source_ids {
                    match self.resolved_ids(Kind::Person, person_id).first() {
                        Some(user_id) => user_ids.push(user_id.clone()),
                        None => {
                            if !left_out_people.contains(person_id) {
                                left_out_people.push(person_id.clone());
                            }
                        }
                    }
                }
                if user_ids.is_empty() {
                    notes.push(note_with(
                        NoteCode::RotationNobody,
                        [("rotation", NoteValue::from(&rotation.name))],
                    ));
                    continue;
                }
                let mut layer =
                    layer_columns(rotation, &rotation.name, order, &timezone, self.input.now);
                layer.insert("projectId".into(), json!(self.input.project_id));
                layer.insert("onCallDutyPolicyScheduleId".into(), json!(schedule_id));
                let (layer_id, _) = self
                    .create_record("OnCallDutyPolicyScheduleLayer", layer, Map::new())
                    .await?;
                order += 1;
                for (index, user_id) in user_ids.iter().enumerate() {
                    let mut layer_user = self.base();
                    layer_user.insert("onCallDutyPolicyScheduleId".into(), json!(schedule_id));
                    layer_user.insert("onCallDutyPolicyScheduleLayerId".into(), json!(layer_id));
                    layer_user.insert("userId".into(), json!(user_id));
                    layer_user.insert("order".into(), json!(index + 1));
                    self.create_record("OnCallDutyPolicyScheduleLayerUser", layer_user, Map::new())
                        .await?;
                }
            }
            let mut owner_notes = Vec::new();
            for (team_id, team_name) in
                self.resolve_owner_teams(&source.owner_team_source_ids, &mut owner_notes)
            {
                let mut owner = self.base();
                owner.insert("onCallDutyPolicyScheduleId".into(), json!(schedule_id));
                owner.insert("teamId".into(), json!(team_id));
                owner.insert("isOwnerNotified".into(), json!(true));
                self.add_part(
                    &mut owner_notes,
                    &team_name,
                    "OnCallDutyPolicyScheduleOwnerTeam",
                    owner,
                )
                .await;
            }
            if group_index == 0 {
                notes.extend(owner_notes);
            }
            self.complete(&record).await?;
        }
        for person_id in &left_out_people {
            notes.push(self.person_left_out(person_id));
        }
        self.resolve(item.kind, &item.source_id, &schedule_ids);
        self.report(
            item,
            ToolImportOutcome::Created,
            schedule_ids,
            None,
            None,
            notes,
        );
        Ok(())
    }

    async fn create_policy(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        let Some(source) = self
            .input
            .snapshot
            .policies
            .iter()
            .find(|policy| policy.source_id == item.source_id)
            .cloned()
        else {
            return Err(ItemError::Failed(format!(
                "{} is no longer in what was read.",
                item.name
            )));
        };
        let mut notes = Vec::new();
        let resolved: Vec<ResolvedLevel> = source
            .levels
            .iter()
            .take(TOOL_IMPORT_MAX_LEVELS_PER_POLICY)
            .enumerate()
            .map(|(index, level)| {
                let mut level_notes = Vec::new();
                let user_ids =
                    self.resolve_targets(Kind::Person, &level.person_source_ids, &mut level_notes);
                let team_ids =
                    self.resolve_targets(Kind::Team, &level.team_source_ids, &mut level_notes);
                let schedule_ids = self.resolve_targets(
                    Kind::OnCallSchedule,
                    &level.schedule_source_ids,
                    &mut level_notes,
                );
                ResolvedLevel {
                    level: level.clone(),
                    position: index + 1,
                    notes: level_notes,
                    user_ids,
                    team_ids,
                    schedule_ids,
                }
            })
            .collect();
        if !resolved.iter().any(pages_someone) {
            for level in &resolved {
                notes.extend(level.notes.iter().cloned());
            }
            self.report(
                item,
                ToolImportOutcome::Skipped,
                Vec::new(),
                Some(note(NoteCode::NothingToPage)),
                None,
                notes,
            );
            return Ok(());
        }
        let levels: Vec<&ResolvedLevel> = if self.input.is_limited_to_one_level_per_policy {
            resolved
                .iter()
                .filter(|level| pages_someone(level))
                .take(1)
                .collect()
        } else {
            resolved.iter().collect()
        };
        for level in &levels {
            notes.extend(level.notes.iter().cloned());
        }
        let mut data = self.base();
        data.insert(
            "repeatPolicyIfNoOneAcknowledges".into(),
            json!(source.repeat_times > 0),
        );
        data.insert(
            "repeatPolicyIfNoOneAcknowledgesNoOfTimes".into(),
            json!(source.repeat_times.max(0)),
        );
        if let Some(description) = &source.description {
            data.insert("description".into(), json!(description));
        }
        let (policy_id, _) = self
            .create_named("OnCallDutyPolicy", &source.name, data, &mut notes)
            .await?;
        let record = self.remember(item, &policy_id, false, None, None).await?;
        let mut order = 1;
        for level in &levels {
            if !pages_someone(level) {
                notes.push(note_with(
                    NoteCode::PolicyLevelLeftOut,
                    [("level", NoteValue::from(level.position))],
                ));
                continue;
            }
            let mut rule = self.base();
            rule.insert("onCallDutyPolicyId".into(), json!(policy_id));
            #[allow(clippy::cast_possible_truncation)]
            let minutes = (level.level.escalate_after_minutes.round() as i64).max(1);
            rule.insert("escalateAfterInMinutes".into(), json!(minutes));
            rule.insert("order".into(), json!(order));
            let mut misc = Map::new();
            misc.insert("users".into(), json!(level.user_ids));
            misc.insert("teams".into(), json!(level.team_ids));
            misc.insert("onCallSchedules".into(), json!(level.schedule_ids));
            self.create_record("OnCallDutyPolicyEscalationRule", rule, misc)
                .await?;
            order += 1;
        }
        for (team_id, team_name) in
            self.resolve_owner_teams(&source.owner_team_source_ids, &mut notes)
        {
            let mut owner = self.base();
            owner.insert("onCallDutyPolicyId".into(), json!(policy_id));
            owner.insert("teamId".into(), json!(team_id));
            owner.insert("isOwnerNotified".into(), json!(true));
            self.add_part(&mut notes, &team_name, "OnCallDutyPolicyOwnerTeam", owner)
                .await;
        }
        self.complete(&record).await?;
        self.resolve(item.kind, &item.source_id, std::slice::from_ref(&policy_id));
        self.report(
            item,
            ToolImportOutcome::Created,
            vec![policy_id],
            None,
            None,
            notes,
        );
        Ok(())
    }
}

/// Whether `name` is `existing` once both are normalized.
pub fn is_same_name(name: &str, existing: &str) -> bool {
    let key = normalize_import_name(name);
    !key.is_empty() && key == normalize_import_name(existing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_name_is_numbered_within_the_column() {
        assert_eq!(numbered_name("Ops", 1, 100), "Ops");
        assert_eq!(numbered_name("Ops  team", 2, 100), "Ops team 2");
        let long = "x".repeat(100);
        assert_eq!(numbered_name(&long, 3, 100).chars().count(), 100);
        assert_eq!(to_error_message("  "), "Something went wrong.");
    }
}
