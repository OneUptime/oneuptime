//! Making what the person chose (`ToolImportApplier`): every record through
//! the same create every API request goes through - its checks, its hooks,
//! as the person who started the import - kind by kind, so what a record
//! names (people for a team, teams and schedules for a policy) is made
//! first. Each record made is remembered in `ToolImportRecord`, first as
//! unfinished, so an import that stops part way is not done twice nor
//! claimed as done. Nothing is reported "Created" that was not made.

use ou_notifications::email_address::is_valid_email_address;
use ou_notifications::node_url::refused_value;

use super::monitors::{build_monitor, MonitorDefaults};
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
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_model_hooks::record_follow_up;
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
    /// The person's word that they may move the subscribers they ticked
    /// (`ToolImportSelection.subscribersConsent`): none comes over without it.
    pub subscribers_consent: bool,
    /// Whether the project's plan lets a status page's visitors choose the
    /// parts they follow; a page comes over without the choice otherwise.
    pub can_let_subscribers_choose_resources: bool,
    /// Whether the person and the plan may make a status page's groups; a page
    /// comes over without them otherwise.
    pub can_create_status_page_groups: bool,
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

/// The colours severities get, from the most severe down (`SEVERITY_COLORS`).
const SEVERITY_COLORS: [&str; 6] = [
    "#ef4444", "#f97316", "#f59e0b", "#eab308", "#84cc16", "#3b82f6",
];

/// The most days of uptime a status page shows (`StatusPage.showUptimeHistoryInDays`).
const MAX_STATUS_PAGE_UPTIME_HISTORY_DAYS: f64 = 90.0;

/// The miscellaneous key a status page create reads to start its uptime bars
/// graded by how long each day was down (`ADD_RECOMMENDED_BAR_COLOR_RULES_MISC_DATA_KEY`).
const ADD_RECOMMENDED_BAR_COLOR_RULES: &str = "addRecommendedBarColorRules";

/// The colours names are given (`DISTINCT_COLORS`).
const DISTINCT_COLORS: [&str; 10] = [
    "#6366f1", "#d97706", "#0d9488", "#ec4899", "#65a30d", "#0284c7", "#ef4444", "#a855f7",
    "#16a34a", "#d946ef",
];

/// `pickColorForName`: the same colour for the same name, every time.
fn pick_color_for_name(name: &str) -> &'static str {
    let mut hash: i32 = 0;
    for unit in name.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    let index = usize::try_from(hash.unsigned_abs()).unwrap_or(0) % DISTINCT_COLORS.len();
    DISTINCT_COLORS[index]
}

/// The colour of a severity of `order` (1 the most severe).
fn severity_color(order: i64) -> &'static str {
    let last = SEVERITY_COLORS.len() - 1;
    let index = usize::try_from(order - 1).map_or(last, |index| index.min(last));
    SEVERITY_COLORS[index]
}

/// `serializeCustomFieldDropdownOptions` of options with no colour: each one
/// trimmed, the empty ones left out, one to a line.
fn serialize_dropdown_options(options: &[String]) -> String {
    options
        .iter()
        .map(|option| option.trim())
        .filter(|option| !option.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The first of what was read with the item's tool id (`find`), or the item's failure.
fn source_of<T: Clone>(
    list: &[T],
    item: &ToolImportPlanItem,
    source_id: impl Fn(&T) -> &str,
) -> Result<T, ItemError> {
    list.iter()
        .find(|candidate| source_id(candidate) == item.source_id)
        .cloned()
        .ok_or_else(|| ItemError::Failed(format!("{} is no longer in what was read.", item.name)))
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
        monitor_defaults: None,
        status_page_resource_ids: HashMap::new(),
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
    /// The project's statuses and severities monitors use, read for the first one.
    monitor_defaults: Option<MonitorDefaults>,
    /// The parts each status page this import made shows, by the page's tool
    /// id, then the part's key.
    status_page_resource_ids: HashMap<String, HashMap<String, String>>,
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
            Kind::IncidentSeverity => self.create_severity(item).await,
            Kind::IncidentState => self.create_incident_state(item).await,
            Kind::IncidentRole => self.create_incident_role(item).await,
            Kind::IncidentCustomField => self.create_custom_field(item).await,
            Kind::OnCallSchedule => self.create_schedule(item).await,
            Kind::OnCallPolicy => self.create_policy(item).await,
            Kind::Monitor => self.create_monitor(item).await,
            Kind::StatusPage => self.create_status_page(item).await,
            Kind::StatusPageSubscriber => self.create_subscriber(item).await,
        }
    }

    // ---- Creating through the API's own path.

    async fn create_record(
        &self,
        table: &str,
        data: Map<String, Value>,
        misc: Map<String, Value>,
    ) -> Result<(String, Vec<String>), DbError> {
        self.create_record_as(table, data, misc, Map::new()).await
    }

    /// A create as the person, with `server_set` written as OneUptime's own
    /// (`ServerSetColumns`): columns nobody may write, the person importing included.
    async fn create_record_as(
        &self,
        table: &str,
        data: Map<String, Value>,
        misc: Map<String, Value>,
        server_set: Map<String, Value>,
    ) -> Result<(String, Vec<String>), DbError> {
        self.create_record_with_hold(table, data, misc, server_set, false)
            .await
    }

    async fn create_record_with_hold(
        &self,
        table: &str,
        data: Map<String, Value>,
        misc: Map<String, Value>,
        server_set: Map<String, Value>,
        caller_holds_follow_up: bool,
    ) -> Result<(String, Vec<String>), DbError> {
        let Some(descriptor) = find_table(table) else {
            return Err(DbError::BadData(format!(
                "{table} is not a table OneUptime has."
            )));
        };
        let mut create_by = CreateBy::new(data, self.input.props.clone());
        create_by.misc_data_props = misc;
        create_by.server_set_columns = server_set;
        create_by.caller_holds_follow_up = caller_holds_follow_up;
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
        self.create_named_with_hold(table, name, data, Map::new(), false, notes)
            .await
    }

    /// [`Self::create_named`], with columns written as OneUptime's own.
    async fn create_named_as(
        &self,
        table: &str,
        name: &str,
        data: Map<String, Value>,
        server_set: Map<String, Value>,
        notes: &mut Vec<ToolImportNote>,
    ) -> Result<(String, String), DbError> {
        self.create_named_with_hold(table, name, data, server_set, false, notes)
            .await
    }

    async fn create_named_with_hold(
        &self,
        table: &str,
        name: &str,
        data: Map<String, Value>,
        server_set: Map<String, Value>,
        caller_holds_follow_up: bool,
        notes: &mut Vec<ToolImportNote>,
    ) -> Result<(String, String), DbError> {
        let mut number = 1;
        loop {
            let candidate = numbered_name(name, number, TOOL_IMPORT_MAX_NAME_LENGTH);
            let mut attempt = data.clone();
            attempt.insert("name".into(), json!(candidate));
            match self
                .create_record_with_hold(
                    table,
                    attempt,
                    Map::new(),
                    server_set.clone(),
                    caller_holds_follow_up,
                )
                .await
            {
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

    /// `addPart`: a part that could not be added is a note, not a failure of
    /// the whole; the part's id when it was.
    async fn add_part(
        &self,
        notes: &mut Vec<ToolImportNote>,
        name: &str,
        table: &str,
        data: Map<String, Value>,
    ) -> Option<String> {
        match self.create_owner_or_part(table, data).await {
            Ok(id) => Some(id),
            Err(error) => {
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
                None
            }
        }
    }

    async fn create_owner_or_part(
        &self,
        table: &str,
        mut data: Map<String, Value>,
    ) -> Result<String, DbError> {
        // `markImportedOwnerTold`: an owner an import adds is written told, so
        // the owner-added jobs send no "you were added as an owner" message per
        // imported record; the column is OneUptime's (`ServerSetColumns`).
        let mut server_set = Map::new();
        if let Some(told) = data.remove("isOwnerNotified") {
            server_set.insert("isOwnerNotified".into(), told);
        }
        let (id, _) = self
            .create_record_as(table, data, Map::new(), server_set)
            .await?;
        Ok(id)
    }

    /// `markMonitorAnnounced` / `markStatusPageAnnounced`, for the owners a
    /// create added itself: one import, one report - its records do not also
    /// each send their owners an "added as owner" message.
    async fn mark_owner_users_told(
        &self,
        table: &str,
        column: &str,
        record_id: &str,
    ) -> Result<(), ApplyStop> {
        let sql = format!(
            r#"UPDATE "{table}" SET "isOwnerNotified" = true, "updatedAt" = now()
                WHERE "{column}" = $1 AND "isOwnerNotified" IS DISTINCT FROM true"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(uuid(record_id)?)
            .execute(self.input.pool)
            .await
            .map_err(|error| database_error(&error))?;
        Ok(())
    }

    /// `finishSimple`: a record made whole in one create.
    async fn finish_simple(
        &mut self,
        item: &ToolImportPlanItem,
        record_id: &str,
        notes: Vec<ToolImportNote>,
    ) -> Result<(), ItemError> {
        self.remember(item, record_id, true, None, None).await?;
        self.resolve(item.kind, &item.source_id, &[record_id.to_string()]);
        self.report(
            item,
            ToolImportOutcome::Created,
            vec![record_id.to_string()],
            None,
            None,
            notes,
        );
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

    // ---- Incident settings.

    async fn create_severity(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.incident_severities, item, |severity| {
            &severity.source_id
        })?;
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        data.insert("color".into(), json!(severity_color(source.order)));
        if let Some(description) = source.description.filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        let (id, _) = self
            .create_record("IncidentSeverity", data, Map::new())
            .await?;
        self.finish_simple(item, &id, Vec::new()).await
    }

    async fn create_incident_state(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.incident_states, item, |state| {
            &state.source_id
        })?;
        // With no order of its own, a new state goes just above the resolved one.
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        data.insert("color".into(), json!(pick_color_for_name(&source.name)));
        data.insert("isCreatedState".into(), json!(false));
        data.insert("isAcknowledgedState".into(), json!(false));
        data.insert("isResolvedState".into(), json!(false));
        if let Some(description) = source.description.filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        let (id, _) = self
            .create_record("IncidentState", data, Map::new())
            .await?;
        self.finish_simple(item, &id, Vec::new()).await
    }

    async fn create_incident_role(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.incident_roles, item, |role| {
            &role.source_id
        })?;
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        data.insert("color".into(), json!(pick_color_for_name(&source.name)));
        // Whether a role is the primary one, and whether it may be deleted, are OneUptime's
        // to set, never a create's: a role made here is neither primary nor kept from
        // deletion, as every role a person adds starts.
        data.insert("canAssignMultipleUsers".into(), json!(false));
        if let Some(description) = source.description.filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        let (id, _) = self.create_record("IncidentRole", data, Map::new()).await?;
        self.finish_simple(item, &id, Vec::new()).await
    }

    async fn create_custom_field(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.incident_custom_fields, item, |field| {
            &field.source_id
        })?;
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        data.insert(
            "customFieldType".into(),
            json!(source.field_type.clone().unwrap_or_default()),
        );
        if let Some(description) = source.description.filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        if !source.options.is_empty() {
            data.insert(
                "dropdownOptions".into(),
                json!(serialize_dropdown_options(&source.options)),
            );
        }
        let (id, _) = self
            .create_record("IncidentCustomField", data, Map::new())
            .await?;
        self.finish_simple(item, &id, Vec::new()).await
    }

    // ---- Monitors.

    /// `getMonitorDefaults`: the project's statuses and severities a new
    /// monitor's criteria use, picked as the Create Monitor form picks them -
    /// the first operational and the first offline status by priority, the
    /// most severe incident and alert severity, and the next alert severity
    /// for expiry warnings. Read once, as OneUptime, for the first monitor.
    async fn monitor_defaults(&mut self) -> Result<MonitorDefaults, ItemError> {
        if let Some(defaults) = &self.monitor_defaults {
            return Ok(defaults.clone());
        }
        let project = uuid(&self.input.project_id)?;
        let statuses = sqlx::query(
            r#"SELECT "_id"::text AS id, COALESCE("isOperationalState", false) AS is_online,
                      COALESCE("isOfflineState", false) AS is_offline
                 FROM "MonitorStatus"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL
                ORDER BY "priority" ASC NULLS LAST, "_id" ASC"#,
        )
        .bind(project)
        .fetch_all(self.input.pool)
        .await
        .map_err(|error| database_error(&error))?;
        let first_status = |flag: &str| {
            statuses
                .iter()
                .find(|row| row.try_get::<bool, _>(flag).unwrap_or(false))
                .and_then(|row| row.try_get::<Option<String>, _>("id").ok().flatten())
        };
        let ranked = |table: &str| {
            format!(
                r#"SELECT "_id"::text FROM "{table}"
                    WHERE "projectId" = $1 AND "deletedAt" IS NULL
                    ORDER BY "order" ASC NULLS LAST, "_id" ASC"#
            )
        };
        let incident_severities: Vec<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(ranked("IncidentSeverity")))
                .bind(project)
                .fetch_all(self.input.pool)
                .await
                .map_err(|error| database_error(&error))?;
        let alert_severities: Vec<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(ranked("AlertSeverity")))
                .bind(project)
                .fetch_all(self.input.pool)
                .await
                .map_err(|error| database_error(&error))?;
        let (Some(online), Some(offline), Some(incident), Some(alert)) = (
            first_status("is_online"),
            first_status("is_offline"),
            incident_severities.first(),
            alert_severities.first(),
        ) else {
            return Err(ItemError::Failed(
                "The project needs an operational and an offline monitor status, an incident severity and an alert severity before monitors can be made.".to_string(),
            ));
        };
        let defaults = MonitorDefaults {
            online_monitor_status_id: online,
            offline_monitor_status_id: offline,
            incident_severity_id: incident.clone(),
            alert_severity_id: alert.clone(),
            // `MonitorRecommendationSeverityMapper`: Warning is the next most severe.
            warning_alert_severity_id: Some(alert_severities.get(1).unwrap_or(alert).clone()),
        };
        self.monitor_defaults = Some(defaults.clone());
        Ok(defaults)
    }

    async fn create_monitor(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.monitors, item, |monitor| {
            &monitor.source_id
        })?;
        let defaults = self.monitor_defaults().await?;
        let built = build_monitor(&source, &defaults).map_err(ItemError::Failed)?;
        let mut data = self.base();
        data.insert("monitorType".into(), json!(built.monitor_type));
        if let Some(description) = source.description.clone().filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        if let Some(steps) = built.monitor_steps {
            data.insert("monitorSteps".into(), steps);
        }
        if let Some(interval) = built.monitoring_interval {
            data.insert("monitoringInterval".into(), json!(interval));
        }
        // Paused in the tool: it comes over paused, to be turned on by hand.
        if source.is_paused {
            data.insert("disableActiveMonitoring".into(), json!(true));
        }
        // No probes are named: it gets the project's default ones, as the form
        // does. Its name is the other tool's, which may hold one name twice: in
        // a project that requires unique names it is numbered, not refused -
        // by the create, as `getNumbersTakenNameData` asks, so the report says
        // nothing of it. One import, one report: its owners are sent no
        // "created" message for it (`markMonitorAnnounced`).
        let mut server_set = Map::new();
        server_set.insert("isOwnerNotifiedOfResourceCreation".into(), json!(true));
        let (monitor_id, _) = self
            .create_named_as("Monitor", &source.name, data, server_set, &mut Vec::new())
            .await?;
        self.mark_owner_users_told("MonitorOwnerUser", "monitorId", &monitor_id)
            .await?;
        self.finish_simple(item, &monitor_id, Vec::new()).await
    }

    fn monitor_name(&self, monitor_id: &str) -> Option<String> {
        self.input
            .snapshot
            .monitors
            .iter()
            .find(|monitor| monitor.source_id == monitor_id)
            .map(|monitor| monitor.name.clone())
            .filter(|name| !name.is_empty())
    }

    // ---- Status pages.

    async fn create_status_page(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        let source = source_of(&self.input.snapshot.status_pages, item, |page| {
            &page.source_id
        })?;
        let mut notes = Vec::new();
        let mut data = self.base();
        data.insert("name".into(), json!(source.name));
        data.insert("isPublicStatusPage".into(), json!(source.is_public));
        if let Some(description) = source.description.clone().filter(|text| !text.is_empty()) {
            data.insert("description".into(), json!(description));
        }
        if let Some(title) = source.page_title.as_deref().filter(|text| !text.is_empty()) {
            let title: String = title.chars().take(TOOL_IMPORT_MAX_NAME_LENGTH).collect();
            data.insert("pageTitle".into(), json!(title));
        }
        if let Some(text) = source
            .page_description
            .clone()
            .filter(|text| !text.is_empty())
        {
            data.insert("pageDescription".into(), json!(text));
        }
        // The days of uptime the page shows, up to the 90 a status page can.
        if let Some(days) = source.history_days.filter(|days| *days > 0.0) {
            #[allow(clippy::cast_possible_truncation)]
            let days = days.round().clamp(1.0, MAX_STATUS_PAGE_UPTIME_HISTORY_DAYS) as i64;
            data.insert("showUptimeHistoryInDays".into(), json!(days));
        }
        if let Some(allows) = source.allows_email_subscribers {
            data.insert("enableEmailSubscribers".into(), json!(allows));
        }
        // Only on a plan that has it; the preview said so otherwise.
        if source.allows_subscribers_to_choose_resources == Some(true)
            && self.input.can_let_subscribers_choose_resources
        {
            data.insert("allowSubscribersToChooseResources".into(), json!(true));
        }
        if let Some(hidden) = source.is_hidden_from_search_engines {
            data.insert("enableSearchEngineIndexing".into(), json!(!hidden));
        }
        // Its uptime bars graded by how long each day was down, as a page made
        // in the dashboard starts - not a whole day in the Offline colour for a
        // minute of it.
        let mut misc = Map::new();
        misc.insert(ADD_RECOMMENDED_BAR_COLOR_RULES.into(), json!(true));
        let mut server_set = Map::new();
        server_set.insert("isOwnerNotifiedOfResourceCreation".into(), json!(true));
        let (page_id, _) = self
            .create_record_as("StatusPage", data, misc, server_set)
            .await?;
        let record = self.remember(item, &page_id, false, None, None).await?;
        self.mark_owner_users_told("StatusPageOwnerUser", "statusPageId", &page_id)
            .await?;
        // The page's groups, in its order - when they may be made.
        let mut group_ids: HashMap<String, String> = HashMap::new();
        if self.input.can_create_status_page_groups {
            for (index, group) in source.groups.iter().enumerate() {
                let mut part = self.base();
                part.insert("statusPageId".into(), json!(page_id));
                let name: String = group
                    .name
                    .chars()
                    .take(TOOL_IMPORT_MAX_NAME_LENGTH)
                    .collect();
                part.insert("name".into(), json!(name));
                part.insert("order".into(), json!(index + 1));
                if let Some(description) = group.description.clone().filter(|text| !text.is_empty())
                {
                    part.insert("description".into(), json!(description));
                }
                if let Some(id) = self
                    .add_part(&mut notes, &group.name, "StatusPageGroup", part)
                    .await
                {
                    group_ids.insert(group.key.clone(), id);
                }
            }
        }
        // The monitors it shows, in its order, each in its group.
        let mut resource_ids: HashMap<String, String> = HashMap::new();
        let mut order = 1;
        for resource in &source.resources {
            let monitor_ids = self.resolved_ids(Kind::Monitor, &resource.monitor_source_id);
            let Some(monitor_id) = monitor_ids.first() else {
                notes.push(note_with(
                    NoteCode::StatusPageMonitorLeftOut,
                    [(
                        "name",
                        NoteValue::from(
                            self.monitor_name(&resource.monitor_source_id)
                                .unwrap_or_else(|| resource.display_name.clone()),
                        ),
                    )],
                ));
                continue;
            };
            let mut part = self.base();
            part.insert("statusPageId".into(), json!(page_id));
            part.insert("monitorId".into(), json!(monitor_id));
            let name: String = resource
                .display_name
                .chars()
                .take(TOOL_IMPORT_MAX_NAME_LENGTH)
                .collect();
            part.insert("displayName".into(), json!(name));
            part.insert("order".into(), json!(order));
            order += 1;
            part.insert("showCurrentStatus".into(), json!(true));
            part.insert(
                "showUptimePercent".into(),
                json!(resource.show_uptime_percent),
            );
            part.insert(
                "showStatusHistoryChart".into(),
                json!(resource.show_status_history_chart),
            );
            if let Some(description) = resource
                .display_description
                .clone()
                .filter(|text| !text.is_empty())
            {
                part.insert("displayDescription".into(), json!(description));
            }
            if let Some(group_id) = resource
                .group_key
                .as_ref()
                .and_then(|key| group_ids.get(key))
            {
                part.insert("statusPageGroupId".into(), json!(group_id));
            }
            if let Some(id) = self
                .add_part(
                    &mut notes,
                    &resource.display_name,
                    "StatusPageResource",
                    part,
                )
                .await
            {
                resource_ids.insert(resource.key.clone(), id);
            }
        }
        self.status_page_resource_ids
            .insert(source.source_id.clone(), resource_ids);
        self.complete(&record).await?;
        self.resolve(item.kind, &item.source_id, std::slice::from_ref(&page_id));
        self.report(
            item,
            ToolImportOutcome::Created,
            vec![page_id],
            None,
            None,
            notes,
        );
        Ok(())
    }

    // ---- Status page subscribers.

    /// Someone who gets a status page's updates by email: subscribed to the
    /// page the import made (or matched), confirmed - they confirmed in the
    /// other tool - and sent nothing now. Only with the person's word that
    /// they may move them.
    async fn create_subscriber(&mut self, item: &ToolImportPlanItem) -> Result<(), ItemError> {
        if !self.input.subscribers_consent {
            self.report(
                item,
                ToolImportOutcome::Skipped,
                Vec::new(),
                Some(note(NoteCode::SubscriberNotConsented)),
                None,
                Vec::new(),
            );
            return Ok(());
        }
        let source = source_of(
            &self.input.snapshot.status_page_subscribers,
            item,
            |subscriber| &subscriber.source_id,
        )?;
        let page_ids = self.resolved_ids(Kind::StatusPage, &source.status_page_source_id);
        let Some(page_id) = page_ids.first() else {
            self.report(
                item,
                ToolImportOutcome::Skipped,
                Vec::new(),
                Some(note(NoteCode::SubscriberPageLeftOut)),
                None,
                Vec::new(),
            );
            return Ok(());
        };
        // `new Email(...)`: trimmed, lowercased, and refused when it is not one.
        let email = source.email.trim().to_lowercase();
        if !is_valid_email_address(&email) {
            return Err(ItemError::Failed(format!(
                "Email {} is not in valid format.",
                refused_value(&email)
            )));
        }
        let mut notes = Vec::new();
        let mut data = self.base();
        data.insert("statusPageId".into(), json!(page_id));
        data.insert("subscriberEmail".into(), json!(email));
        data.insert("isSubscriptionConfirmed".into(), json!(true));
        data.insert("sendYouHaveSubscribedMessage".into(), json!(false));
        data.insert("isSubscribedToAllEventTypes".into(), json!(true));
        // The parts of the page they follow, when every one of them came over
        // on the page this import made; otherwise the whole page, and a note.
        let followed: Vec<String> = self
            .status_page_resource_ids
            .get(&source.status_page_source_id)
            .map(|ids| {
                source
                    .resource_keys
                    .iter()
                    .filter_map(|key| ids.get(key).cloned())
                    .collect()
            })
            .unwrap_or_default();
        if !source.resource_keys.is_empty() && followed.len() == source.resource_keys.len() {
            data.insert("isSubscribedToAllResources".into(), json!(false));
            data.insert(
                "statusPageResources".into(),
                Value::Array(followed.iter().map(|id| json!({ "_id": id })).collect()),
            );
        } else {
            data.insert("isSubscribedToAllResources".into(), json!(true));
            if !source.resource_keys.is_empty() {
                notes.push(note(NoteCode::SubscriberFollowsWholePage));
            }
        }
        let (subscriber_id, _) = self
            .create_record("StatusPageSubscriber", data, Map::new())
            .await?;
        self.finish_simple(item, &subscriber_id, notes).await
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
        // Hold the policy's "On-Call Policy Created" announcement until the owner teams
        // added below are in (`CreatedNotificationHold`, as the `Caller`, #14706), so
        // workspace notification rules matching on owner teams see them; the owner rows
        // are written told, as Node's.
        let (policy_id, _) = self
            .create_named_with_hold(
                "OnCallDutyPolicy",
                &source.name,
                data,
                Map::new(),
                true,
                &mut notes,
            )
            .await?;
        let policy_record = WorkspaceRecord::new(
            &self.input.project_id,
            WorkspaceEventType::OnCallDutyPolicy,
            &policy_id,
        );
        let setup: Result<String, ItemError> = async {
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
            Ok(record)
        }
        .await;
        record_follow_up::let_go(self.input.service.primary_pool(), &policy_record, false).await;
        let record = setup?;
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
    use crate::tool_import::types::{
        item_key, ImportedIncidentCustomField, ImportedIncidentRole, ImportedIncidentRoleKind,
        ImportedIncidentSeverity, ImportedIncidentState, ImportedIncidentStateKind,
        ImportedMonitor, ImportedPerson, ImportedPolicy, ImportedPolicyLevel, ImportedRestriction,
        ImportedRotation, ImportedSchedule, ImportedService, ImportedStatusPage,
        ImportedStatusPageGroup, ImportedStatusPageResource, ImportedStatusPageSubscriber,
        ImportedTeam, ToolImportItemSummary,
    };
    use ou_db_pg::hooks::{HookContext, ModelHooks, OnCreate, PgHookRegistry};
    use ou_db_pg::props::{PlanType, UserPermission, UserTenantAccessPermission};
    use ou_db_pg::{PgRow, PgServiceConfig, SqlxPgExecutor};
    use ou_domain_incidents::hooks::{
        register_model_hooks as register_incident_hooks, IncidentsHookDeps,
    };
    use ou_model_hooks::{register_model_hooks, ModelHookDeps};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    struct TestTeamMemberInviteHook {
        pool: PgPool,
    }

    #[async_trait]
    impl ModelHooks for TestTeamMemberInviteHook {
        async fn on_before_create(
            &self,
            _ctx: HookContext<'_>,
            mut create_by: CreateBy,
        ) -> Result<OnCreate, DbError> {
            if let Some(email) = create_by
                .misc_data_props
                .get("email")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if email == "already@acme.test" || email == "missing-already@acme.test" {
                    return Err(DbError::BadData(ALREADY_INVITED_MESSAGE.to_string()));
                }
                let uid = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
                       VALUES ($1, 1, $2, $3, $4)"#,
                )
                .bind(uid)
                .bind(
                    create_by
                        .misc_data_props
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("Invited"),
                )
                .bind(email)
                .bind(format!("u-{}", uid.simple()))
                .execute(&self.pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
                create_by
                    .data
                    .insert("userId".into(), json!(uid.to_string()));
            }
            Ok(OnCreate::new(create_by))
        }
    }

    struct DuplicateNameTeamHook;

    #[async_trait]
    impl ModelHooks for DuplicateNameTeamHook {
        async fn on_before_create(
            &self,
            _ctx: HookContext<'_>,
            create_by: CreateBy,
        ) -> Result<OnCreate, DbError> {
            if create_by.data.get("name").and_then(Value::as_str) == Some("Taken Team") {
                return Err(DbError::NameTaken {
                    message: "A team with this name already exists.".to_string(),
                    key_columns: Vec::new(),
                    constraint: None,
                    taken_by: None,
                });
            }
            Ok(OnCreate::new(create_by))
        }
    }

    struct CountingProgress {
        stop_after: usize,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl ApplyProgress for CountingProgress {
        async fn progress(&self, _done: u64, _total: u64, _kind: Option<Kind>) -> bool {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            n < self.stop_after
        }
    }

    fn plan_item(
        kind: Kind,
        source_id: &str,
        name: &str,
        action: ToolImportAction,
    ) -> ToolImportPlanItem {
        ToolImportPlanItem {
            key: item_key(kind, source_id),
            kind,
            source_id: source_id.to_string(),
            name: name.to_string(),
            action,
            reason: None,
            notes: Vec::new(),
            existing_record_id: None,
            additional_record_ids: None,
            is_selectable: matches!(action, ToolImportAction::Create | ToolImportAction::Invite),
            is_selected_by_default: matches!(
                action,
                ToolImportAction::Create | ToolImportAction::Invite
            ),
            summary: ToolImportItemSummary::default(),
            references: Vec::new(),
        }
    }

    #[test]
    fn a_taken_name_is_numbered_within_the_column() {
        assert_eq!(numbered_name("Ops", 1, 100), "Ops");
        assert_eq!(numbered_name("Ops  team", 2, 100), "Ops team 2");
        let long = "x".repeat(100);
        assert_eq!(numbered_name(&long, 3, 100).chars().count(), 100);
        assert_eq!(to_error_message("  "), "Something went wrong.");
        let huge = "e".repeat(600);
        let truncated = to_error_message(&huge);
        assert_eq!(truncated.chars().count(), MAX_ERROR_LENGTH);
        assert!(truncated.ends_with('…'));

        assert_eq!(pick_color_for_name("Alpha"), pick_color_for_name("Alpha"));
        assert_eq!(severity_color(1), "#ef4444");
        assert_eq!(severity_color(99), "#3b82f6");
        assert_eq!(severity_color(0), "#3b82f6");
        assert_eq!(
            serialize_dropdown_options(&[" A ".into(), "".into(), "B".into()]),
            "A\nB"
        );
        assert!(is_same_name("  Ops  Team ", "ops team"));
        assert!(!is_same_name("   ", "ops"));
        let mut obj_row = PgRow::new();
        obj_row.insert("_id".into(), json!({ "value": "wrapped-1" }));
        assert_eq!(id_of(&obj_row, "_id").as_deref(), Some("wrapped-1"));
        obj_row.insert("num".into(), json!(42));
        assert_eq!(id_of(&obj_row, "num"), None);
    }

    #[tokio::test]
    async fn live_pg_apply_creates_all_twelve_resource_kinds_handles_resume_and_cancel(
    ) -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &ModelHookDeps::default().with_postgres(pool.clone()),
        )?;
        register_incident_hooks(
            &mut hooks,
            &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
        )?;
        hooks.register_additional(
            "TeamMember",
            Arc::new(TestTeamMemberInviteHook { pool: pool.clone() }),
        )?;
        hooks.register_additional("Team", Arc::new(DuplicateNameTeamHook))?;

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );

        let project_id = Uuid::new_v4();
        let owner_user_id = Uuid::new_v4();
        let already_user_id = Uuid::new_v4();
        let invite_team_id = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        let other_run_id = Uuid::new_v4();
        let online_status_id = Uuid::new_v4();
        let offline_status_id = Uuid::new_v4();
        let seed_inc_sev_id = Uuid::new_v4();
        let seed_alert_sev_1 = Uuid::new_v4();
        let seed_alert_sev_2 = Uuid::new_v4();
        let now = Utc::now();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Import Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("imp-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        for (uid, name, email) in [
            (owner_user_id, "Owner", "owner@acme.test"),
            (already_user_id, "Already", "already@acme.test"),
        ] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
                   VALUES ($1, 1, $2, $3, $4)"#,
            )
            .bind(uid)
            .bind(name)
            .bind(email)
            .bind(format!("u-{}", uid.simple()))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Members', 'members')"#,
        )
        .bind(invite_team_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        for uid in [owner_user_id, already_user_id] {
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES ($1, 1, $2, $3, $4, TRUE)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(invite_team_id)
            .bind(uid)
            .execute(&pool)
            .await?;
        }
        for (ms_id, name, online, offline, prio) in [
            (online_status_id, "Operational", true, false, 1_i32),
            (offline_status_id, "Offline", false, true, 2_i32),
        ] {
            sqlx::query(
                r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority")
                   VALUES ($1, 1, $2, $3, $4, '#00ff00', $5, $6, $7)"#,
            )
            .bind(ms_id)
            .bind(project_id)
            .bind(name)
            .bind(name.to_lowercase())
            .bind(online)
            .bind(offline)
            .bind(prio)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'SEV0', 'sev0', '#ef4444', 1)"#,
        )
        .bind(seed_inc_sev_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        for (as_id, name, order) in [
            (seed_alert_sev_1, "Critical", 1_i32),
            (seed_alert_sev_2, "Warning", 2_i32),
        ] {
            sqlx::query(
                r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ($1, 1, $2, $3, $4, '#ef4444', $5)"#,
            )
            .bind(as_id)
            .bind(project_id)
            .bind(name)
            .bind(name.to_lowercase())
            .bind(order)
            .execute(&pool)
            .await?;
        }
        for rid in [run_id, other_run_id] {
            sqlx::query(
                r#"INSERT INTO "ToolImportRun"
                       ("_id", "createdAt", "updatedAt", "version", "projectId", "source", "status",
                        "createdByUserId", "createdByActorType", "createdByActorId")
                   VALUES ($1, $2, $2, 1, $3, 'IncidentIo', 'Importing', $4, 'User', $4)"#,
            )
            .bind(rid)
            .bind(now)
            .bind(project_id)
            .bind(owner_user_id)
            .execute(&pool)
            .await?;
        }

        // Pre-seed ToolImportRecord rows to exercise resume_if_recorded:
        // 1. Complete record from THIS run (resumed as Created)
        // 2. Incomplete record from THIS run (reported Failed with StoppedPartWay)
        // 3. Stale record from ANOTHER run (deleted and re-created fresh)
        let resumed_role_id = Uuid::new_v4();
        let stopped_role_id = Uuid::new_v4();
        let stale_svc_rec_id = Uuid::new_v4();
        for (rec_rid, kind_s, src_id, rec_id, complete, belongs_to) in [
            (
                Uuid::new_v4(),
                "IncidentRole",
                "role-resumed",
                resumed_role_id,
                true,
                run_id,
            ),
            (
                Uuid::new_v4(),
                "IncidentRole",
                "role-stopped",
                stopped_role_id,
                false,
                run_id,
            ),
            (
                Uuid::new_v4(),
                "Service",
                "svc-1",
                stale_svc_rec_id,
                true,
                other_run_id,
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "ToolImportRecord"
                       ("_id", "createdAt", "updatedAt", "version", "projectId", "source", "kind",
                        "sourceId", "recordId", "name", "isComplete", "toolImportRunId", "createdByActorType")
                   VALUES ($1, $2, $2, 1, $3, 'IncidentIo', $4, $5, $6, 'Seed', $7, $8, 'System')"#,
            )
            .bind(rec_rid)
            .bind(now)
            .bind(project_id)
            .bind(kind_s)
            .bind(src_id)
            .bind(rec_id)
            .bind(complete)
            .bind(belongs_to)
            .execute(&pool)
            .await?;
        }

        let mut snapshot =
            ToolImportSnapshot::empty(ToolImportSource::IncidentIo, now.to_rfc3339());
        snapshot.people = vec![
            ImportedPerson {
                source_id: "p-invite".into(),
                name: "New Alice".into(),
                email: Some("new.alice@acme.test".into()),
                is_active: true,
                notes: Vec::new(),
            },
            ImportedPerson {
                source_id: "p-noemail".into(),
                name: "No Mail".into(),
                email: None,
                is_active: true,
                notes: Vec::new(),
            },
            ImportedPerson {
                source_id: "p-already".into(),
                name: "Already".into(),
                email: Some("already@acme.test".into()),
                is_active: true,
                notes: Vec::new(),
            },
            ImportedPerson {
                source_id: "p-missing-already".into(),
                name: "Missing Already".into(),
                email: Some("missing-already@acme.test".into()),
                is_active: true,
                notes: Vec::new(),
            },
        ];
        snapshot.teams = vec![ImportedTeam {
            source_id: "t-taken".into(),
            name: "Taken Team".into(),
            description: Some("Renamed automatically".into()),
            member_source_ids: vec!["p-invite".into(), "p-missing-person".into()],
            notes: Vec::new(),
        }];
        snapshot.services = vec![ImportedService {
            source_id: "svc-1".into(),
            name: "Checkout API".into(),
            description: Some("Handles payments".into()),
            owner_team_source_ids: vec!["t-taken".into(), "t-nonexistent".into()],
            is_enabled: Some(true),
            notes: Vec::new(),
        }];
        snapshot.incident_severities = vec![ImportedIncidentSeverity {
            source_id: "sev-1".into(),
            name: "SEV1 Imported".into(),
            description: Some("High impact".into()),
            order: 2,
            notes: Vec::new(),
        }];
        snapshot.incident_states = vec![ImportedIncidentState {
            source_id: "st-1".into(),
            name: "Investigating".into(),
            description: Some("Active triage".into()),
            kind: ImportedIncidentStateKind::InProgress,
            source_category: "triage".into(),
            order: 2,
            notes: Vec::new(),
        }];
        snapshot.incident_roles = vec![ImportedIncidentRole {
            source_id: "role-1".into(),
            name: "Comms Lead".into(),
            description: Some("Updates customers".into()),
            kind: ImportedIncidentRoleKind::Custom,
            notes: Vec::new(),
        }];
        snapshot.incident_custom_fields = vec![ImportedIncidentCustomField {
            source_id: "cf-1".into(),
            name: "Region".into(),
            description: Some("Affected region".into()),
            field_type: Some("Dropdown".into()),
            options: vec!["US".into(), "EU".into()],
            is_from_catalog: false,
            notes: Vec::new(),
        }];
        snapshot.schedules = vec![ImportedSchedule {
            source_id: "sched-1".into(),
            name: "Primary On-Call".into(),
            description: Some("Main rotation".into()),
            timezone: "America/New_York".into(),
            is_enabled: true,
            owner_team_source_ids: vec!["t-taken".into()],
            rotations: vec![
                ImportedRotation {
                    key: "rot-1".into(),
                    name: "Weekday".into(),
                    starts_at: "2026-01-01T09:00:00Z".into(),
                    interval_type: "Week".into(),
                    interval_count: 1,
                    restriction: Some(ImportedRestriction::Daily {
                        start_time: "09:00".into(),
                        end_time: "17:00".into(),
                    }),
                    participant_source_ids: vec!["p-invite".into(), "p-ghost".into()],
                    precedence: Some(1.0),
                    notes: Vec::new(),
                },
                ImportedRotation {
                    key: "rot-empty".into(),
                    name: "Empty Shift".into(),
                    starts_at: "2026-01-01T09:00:00Z".into(),
                    interval_type: "Day".into(),
                    interval_count: 1,
                    restriction: None,
                    participant_source_ids: vec!["p-ghost".into()],
                    precedence: None,
                    notes: Vec::new(),
                },
            ],
            notes: Vec::new(),
        }];
        snapshot.policies = vec![
            ImportedPolicy {
                source_id: "pol-1".into(),
                name: "Escalation Alpha".into(),
                description: Some("Pages primary".into()),
                owner_team_source_ids: vec!["t-taken".into()],
                levels: vec![
                    ImportedPolicyLevel {
                        escalate_after_minutes: 10.0,
                        person_source_ids: vec!["p-invite".into(), "p-ghost".into()],
                        team_source_ids: vec!["t-taken".into(), "t-ghost".into()],
                        schedule_source_ids: vec!["sched-1".into(), "sched-ghost".into()],
                    },
                    ImportedPolicyLevel {
                        escalate_after_minutes: 20.0,
                        person_source_ids: vec!["p-ghost".into()],
                        team_source_ids: Vec::new(),
                        schedule_source_ids: Vec::new(),
                    },
                ],
                repeat_times: 2,
                is_unreadable: None,
                notes: Vec::new(),
            },
            ImportedPolicy {
                source_id: "pol-empty".into(),
                name: "Unreachable Policy".into(),
                description: None,
                owner_team_source_ids: Vec::new(),
                levels: vec![ImportedPolicyLevel {
                    escalate_after_minutes: 5.0,
                    person_source_ids: vec!["p-ghost".into()],
                    team_source_ids: Vec::new(),
                    schedule_source_ids: Vec::new(),
                }],
                repeat_times: 0,
                is_unreadable: None,
                notes: Vec::new(),
            },
        ];
        snapshot.monitors = vec![ImportedMonitor {
            source_id: "mon-1".into(),
            name: "Homepage".into(),
            description: Some("Main site".into()),
            source_type: "http".into(),
            monitor_type: Some("Website".into()),
            destination: Some("https://acme.example.com".into()),
            interval_seconds: Some(60.0),
            is_paused: true,
            ..ImportedMonitor::default()
        }];
        snapshot.status_pages = vec![ImportedStatusPage {
            source_id: "sp-1".into(),
            name: "Acme Status".into(),
            description: Some("Public page".into()),
            page_title: Some("Acme Status".into()),
            page_description: Some("All systems".into()),
            is_public: true,
            history_days: Some(120.0),
            allows_email_subscribers: Some(true),
            allows_subscribers_to_choose_resources: Some(true),
            is_hidden_from_search_engines: Some(true),
            groups: vec![ImportedStatusPageGroup {
                key: "g1".into(),
                name: "Core".into(),
                description: Some("Core services".into()),
            }],
            resources: vec![
                ImportedStatusPageResource {
                    key: "r1".into(),
                    monitor_source_id: "mon-1".into(),
                    group_key: Some("g1".into()),
                    display_name: "Web".into(),
                    display_description: Some("Frontend".into()),
                    show_uptime_percent: true,
                    show_status_history_chart: true,
                },
                ImportedStatusPageResource {
                    key: "r-missing".into(),
                    monitor_source_id: "mon-missing".into(),
                    group_key: None,
                    display_name: "Missing Mon".into(),
                    display_description: None,
                    show_uptime_percent: false,
                    show_status_history_chart: false,
                },
            ],
            notes: Vec::new(),
        }];
        snapshot.status_page_subscribers = vec![
            ImportedStatusPageSubscriber {
                source_id: "sub-1".into(),
                email: "Fan@Acme.Test".into(),
                status_page_source_id: "sp-1".into(),
                resource_keys: vec!["r1".into()],
                skip_reason: None,
                notes: Vec::new(),
            },
            ImportedStatusPageSubscriber {
                source_id: "sub-whole".into(),
                email: "whole@acme.test".into(),
                status_page_source_id: "sp-1".into(),
                resource_keys: vec!["r-unknown".into()],
                skip_reason: None,
                notes: Vec::new(),
            },
            ImportedStatusPageSubscriber {
                source_id: "sub-bad-email".into(),
                email: "not-an-email".into(),
                status_page_source_id: "sp-1".into(),
                resource_keys: Vec::new(),
                skip_reason: None,
                notes: Vec::new(),
            },
            ImportedStatusPageSubscriber {
                source_id: "sub-no-page".into(),
                email: "orphan@acme.test".into(),
                status_page_source_id: "sp-missing".into(),
                resource_keys: Vec::new(),
                skip_reason: None,
                notes: Vec::new(),
            },
        ];

        let mut skip_item = plan_item(
            Kind::Service,
            "svc-skip",
            "Skipped Svc",
            ToolImportAction::Skip,
        );
        skip_item.reason = Some(note(NoteCode::NotSelected));
        let mut match_ref_item = plan_item(
            Kind::Team,
            "t-dup-match",
            "Dup Match",
            ToolImportAction::Match,
        );
        match_ref_item.references = vec![item_key(Kind::Team, "t-taken")];
        let mut already_item = plan_item(
            Kind::IncidentRole,
            "role-already",
            "Already Role",
            ToolImportAction::AlreadyImported,
        );
        already_item.existing_record_id = Some(Uuid::new_v4().to_string());
        let unselected_item = plan_item(
            Kind::IncidentRole,
            "role-unselected",
            "Unselected Role",
            ToolImportAction::Create,
        );
        let missing_snapshot_item = plan_item(
            Kind::Team,
            "t-missing-snap",
            "Missing In Snapshot",
            ToolImportAction::Create,
        );

        let items = vec![
            plan_item(
                Kind::Person,
                "p-invite",
                "New Alice",
                ToolImportAction::Invite,
            ),
            plan_item(
                Kind::Person,
                "p-noemail",
                "No Mail",
                ToolImportAction::Invite,
            ),
            plan_item(
                Kind::Person,
                "p-already",
                "Already",
                ToolImportAction::Invite,
            ),
            plan_item(
                Kind::Person,
                "p-missing-already",
                "Missing Already",
                ToolImportAction::Invite,
            ),
            plan_item(
                Kind::Team,
                "t-taken",
                "Taken Team",
                ToolImportAction::Create,
            ),
            match_ref_item,
            missing_snapshot_item,
            plan_item(
                Kind::Service,
                "svc-1",
                "Checkout API",
                ToolImportAction::Create,
            ),
            skip_item,
            plan_item(
                Kind::IncidentSeverity,
                "sev-1",
                "SEV1 Imported",
                ToolImportAction::Create,
            ),
            plan_item(
                Kind::IncidentState,
                "st-1",
                "Investigating",
                ToolImportAction::Create,
            ),
            plan_item(
                Kind::IncidentRole,
                "role-1",
                "Comms Lead",
                ToolImportAction::Create,
            ),
            plan_item(
                Kind::IncidentRole,
                "role-resumed",
                "Resumed Role",
                ToolImportAction::Create,
            ),
            plan_item(
                Kind::IncidentRole,
                "role-stopped",
                "Stopped Role",
                ToolImportAction::Create,
            ),
            already_item,
            unselected_item.clone(),
            plan_item(
                Kind::IncidentCustomField,
                "cf-1",
                "Region",
                ToolImportAction::Create,
            ),
            plan_item(
                Kind::OnCallSchedule,
                "sched-1",
                "Primary On-Call",
                ToolImportAction::Create,
            ),
            plan_item(
                Kind::OnCallPolicy,
                "pol-1",
                "Escalation Alpha",
                ToolImportAction::Create,
            ),
            plan_item(
                Kind::OnCallPolicy,
                "pol-empty",
                "Unreachable Policy",
                ToolImportAction::Create,
            ),
            plan_item(Kind::Monitor, "mon-1", "Homepage", ToolImportAction::Create),
            plan_item(
                Kind::StatusPage,
                "sp-1",
                "Acme Status",
                ToolImportAction::Create,
            ),
            plan_item(
                Kind::StatusPageSubscriber,
                "sub-1",
                "Fan@Acme.Test",
                ToolImportAction::Create,
            ),
            plan_item(
                Kind::StatusPageSubscriber,
                "sub-whole",
                "whole@acme.test",
                ToolImportAction::Create,
            ),
            plan_item(
                Kind::StatusPageSubscriber,
                "sub-bad-email",
                "not-an-email",
                ToolImportAction::Create,
            ),
            plan_item(
                Kind::StatusPageSubscriber,
                "sub-no-page",
                "orphan@acme.test",
                ToolImportAction::Create,
            ),
        ];
        let selected_keys: HashSet<String> = items
            .iter()
            .filter(|i| i.key != unselected_item.key && i.is_selectable)
            .map(|i| i.key.clone())
            .collect();
        let plan = ToolImportPlan {
            source: ToolImportSource::IncidentIo,
            account_name: Some("Acme".into()),
            read_at: now.to_rfc3339(),
            items,
            invite_teams: Vec::new(),
            default_invite_team_id: None,
            notes: Vec::new(),
        };

        let mut props =
            InteractionProps::for_user(owner_user_id.to_string(), Some(project_id.to_string()));
        props.current_plan = Some(PlanType::Enterprise);
        props.user_tenant_access_permission.insert(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );

        let input_debug = ApplyInput {
            service: &service,
            pool: &pool,
            props: props.clone(),
            project_id: project_id.to_string(),
            run_id: run_id.to_string(),
            source: ToolImportSource::IncidentIo,
            snapshot: &snapshot,
            plan: &plan,
            selected_keys: selected_keys.clone(),
            invite_team_id: Some(invite_team_id.to_string()),
            is_limited_to_one_level_per_policy: false,
            subscribers_consent: true,
            can_let_subscribers_choose_resources: true,
            can_create_status_page_groups: true,
            now,
            progress: None,
        };
        assert!(format!("{input_debug:?}").contains("ApplyInput"));

        let report = apply(input_debug)
            .await
            .map_err(|stop| format!("apply failed: {stop:?}"))?;

        let outcome_of = |k: Kind, sid: &str| -> Option<ToolImportOutcome> {
            report
                .items
                .iter()
                .find(|i| i.kind == k && i.source_id == sid)
                .map(|i| i.outcome)
        };
        assert_eq!(
            outcome_of(Kind::Person, "p-invite"),
            Some(ToolImportOutcome::Invited)
        );
        assert_eq!(
            outcome_of(Kind::Person, "p-noemail"),
            Some(ToolImportOutcome::Skipped)
        );
        assert_eq!(
            outcome_of(Kind::Person, "p-already"),
            Some(ToolImportOutcome::Matched)
        );
        assert_eq!(
            outcome_of(Kind::Person, "p-missing-already"),
            Some(ToolImportOutcome::Failed)
        );
        assert_eq!(
            outcome_of(Kind::Team, "t-taken"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::Team, "t-dup-match"),
            Some(ToolImportOutcome::Matched)
        );
        assert_eq!(
            outcome_of(Kind::Team, "t-missing-snap"),
            Some(ToolImportOutcome::Failed)
        );
        assert_eq!(
            outcome_of(Kind::Service, "svc-1"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::Service, "svc-skip"),
            Some(ToolImportOutcome::Skipped)
        );
        assert_eq!(
            outcome_of(Kind::IncidentSeverity, "sev-1"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::IncidentState, "st-1"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::IncidentRole, "role-1"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::IncidentRole, "role-resumed"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::IncidentRole, "role-stopped"),
            Some(ToolImportOutcome::Failed)
        );
        assert_eq!(
            outcome_of(Kind::IncidentRole, "role-already"),
            Some(ToolImportOutcome::AlreadyImported)
        );
        assert_eq!(
            outcome_of(Kind::IncidentRole, "role-unselected"),
            Some(ToolImportOutcome::Skipped)
        );
        assert_eq!(
            outcome_of(Kind::IncidentCustomField, "cf-1"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::OnCallSchedule, "sched-1"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::OnCallPolicy, "pol-1"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::OnCallPolicy, "pol-empty"),
            Some(ToolImportOutcome::Skipped)
        );
        assert_eq!(
            outcome_of(Kind::Monitor, "mon-1"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::StatusPage, "sp-1"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::StatusPageSubscriber, "sub-1"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::StatusPageSubscriber, "sub-whole"),
            Some(ToolImportOutcome::Created)
        );
        assert_eq!(
            outcome_of(Kind::StatusPageSubscriber, "sub-bad-email"),
            Some(ToolImportOutcome::Failed)
        );
        assert_eq!(
            outcome_of(Kind::StatusPageSubscriber, "sub-no-page"),
            Some(ToolImportOutcome::Skipped)
        );

        // Verify Team "Taken Team" was numbered to "Taken Team 2"
        let team_item = report
            .items
            .iter()
            .find(|i| i.kind == Kind::Team && i.source_id == "t-taken")
            .ok_or("team item")?;
        assert!(team_item
            .notes
            .iter()
            .any(|n| n.code == NoteCode::NameNumbered));

        // Exercise: no subscribers_consent skips subscriber, no invite_team_id skips person, and cancellation via ApplyProgress!
        let tiny_plan = ToolImportPlan {
            source: ToolImportSource::IncidentIo,
            account_name: None,
            read_at: now.to_rfc3339(),
            items: vec![
                plan_item(
                    Kind::Person,
                    "p-invite",
                    "New Alice",
                    ToolImportAction::Invite,
                ),
                plan_item(
                    Kind::StatusPageSubscriber,
                    "sub-1",
                    "Fan@Acme.Test",
                    ToolImportAction::Create,
                ),
            ],
            invite_teams: Vec::new(),
            default_invite_team_id: None,
            notes: Vec::new(),
        };
        let tiny_sel: HashSet<String> = tiny_plan.items.iter().map(|i| i.key.clone()).collect();
        let no_consent_report = apply(ApplyInput {
            service: &service,
            pool: &pool,
            props: props.clone(),
            project_id: project_id.to_string(),
            run_id: other_run_id.to_string(),
            source: ToolImportSource::IncidentIo,
            snapshot: &snapshot,
            plan: &tiny_plan,
            selected_keys: tiny_sel.clone(),
            invite_team_id: None,
            is_limited_to_one_level_per_policy: true,
            subscribers_consent: false,
            can_let_subscribers_choose_resources: false,
            can_create_status_page_groups: false,
            now,
            progress: None,
        })
        .await
        .map_err(|stop| format!("no consent apply failed: {stop:?}"))?;
        assert!(no_consent_report
            .items
            .iter()
            .all(|i| i.outcome == ToolImportOutcome::Skipped));

        let stopper = CountingProgress {
            stop_after: 0,
            calls: AtomicUsize::new(0),
        };
        let stopped = apply(ApplyInput {
            service: &service,
            pool: &pool,
            props,
            project_id: project_id.to_string(),
            run_id: other_run_id.to_string(),
            source: ToolImportSource::IncidentIo,
            snapshot: &snapshot,
            plan: &tiny_plan,
            selected_keys: tiny_sel,
            invite_team_id: None,
            is_limited_to_one_level_per_policy: false,
            subscribers_consent: false,
            can_let_subscribers_choose_resources: false,
            can_create_status_page_groups: false,
            now,
            progress: Some(&stopper),
        })
        .await;
        assert_eq!(stopped, Err(ApplyStop::Stopped));
        Ok(())
    }
}
