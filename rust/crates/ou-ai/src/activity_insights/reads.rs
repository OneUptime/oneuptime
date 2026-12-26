//! What the pages read alike. The incidents, alerts, commands and findings a page names are read
//! as the person who opened it, so it names none they may not see; what it only counts is read as
//! OneUptime itself.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_db_pg::table_permission::may_read_columns;
use ou_db_pg::{find_table, DbError, FindBy, InteractionProps, PgRow, PgService, ScopePredicate};
use ou_model_hooks::js;
use ou_schema_ir::PgTableDescriptor;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    has_completed, report_conclusions, runs_needing_report, Conclusion, FailedCommand, Fix, Input,
    Investigation, Subject, SubjectLink,
};
use crate::auto_remediation::suggestion::{SuggestionStatus, VerificationStatus};
use crate::code_task::reads::Runs;
use crate::daily_limits::to_iso_string;
use crate::investigation_card::{row_uuid, SubjectKind};
use crate::unified_approval::{row_text, row_time};

/// The most characters a page shows of a command, and of any other text of a record.
pub(super) const MAX_COMMAND_LENGTH: usize = 500;
pub(super) const MAX_TEXT_LENGTH: usize = 300;

/// The most failed commands a page lists.
const MAX_FAILED_COMMANDS: usize = 50;

/// What is read of an investigation.
pub(super) const INVESTIGATION_COLUMNS: [&str; 9] = [
    "_id",
    "status",
    "analysisTldr",
    "createdAt",
    "completedAt",
    "triggeredByIncidentId",
    "triggeredByAlertId",
    "humanVerdict",
    "autoGrade",
];

/// What is read of a fix.
pub(super) const FIX_COLUMNS: [&str; 9] = [
    "_id",
    "status",
    "verificationStatus",
    "createdAt",
    "approvedAt",
    "approvedFrom",
    "firstApprovedByUserId",
    "incidentId",
    "alertId",
];

const INCIDENT_COLUMNS: [&str; 6] = [
    "_id",
    "createdAt",
    "title",
    "incidentNumber",
    "incidentNumberWithPrefix",
    "seriesLabels",
];

const ALERT_COLUMNS: [&str; 7] = [
    "_id",
    "createdAt",
    "title",
    "alertNumber",
    "alertNumberWithPrefix",
    "monitorId",
    "seriesLabels",
];

const COMMAND_COLUMNS: [&str; 8] = [
    "_id",
    "createdAt",
    "completedAt",
    "origin",
    "aiRunId",
    "autoRemediationSuggestionId",
    "exitCode",
    "errorMessage",
];

/// What a command ran. Fewer people may read it than may read that it ran.
pub(super) const COMMAND_TEXT_COLUMNS: [&str; 2] = ["payload", "script"];

const MONITORS_OF_INCIDENTS: &str = r#"SELECT "incidentId", "monitorId" FROM "IncidentMonitor"
 WHERE "incidentId" = ANY($1) ORDER BY "monitorId""#;

/// Who opens a page about what OneUptime AI did, and what the page is read from.
#[derive(Debug, Clone)]
pub struct PageReader {
    /// The records.
    pub service: Arc<PgService>,
    /// The database they are kept in.
    pub pool: PgPool,
    /// The project the page is of.
    pub project_id: Uuid,
    /// The reader, with what they may do in that project.
    pub props: InteractionProps,
}

impl PageReader {
    /// Links to those of these incidents, or alerts, that the reader may see, by id. `None` when
    /// they may see none of that kind at all.
    pub async fn links_to(
        &self,
        kind: SubjectKind,
        ids: &[String],
    ) -> Result<Option<HashMap<String, SubjectLink>>, DbError> {
        let rows = subject_rows(kind)
            .with("_id", any_of(ids))
            .newest(ids.len().max(1));
        let Some(rows) = Reads::by(self).permitted(rows).await? else {
            return Ok(None);
        };
        let subjects = rows.iter().filter_map(|row| subject(kind, row));
        let links = subjects.map(|subject| (subject.id.clone(), subject.link()));
        Ok(Some(links.collect()))
    }
}

/// The rows of the project's records that a page asks for.
pub(super) struct Rows<'a> {
    table: &'static str,
    columns: &'a [&'static str],
    query: Map<String, Value>,
    narrowed_by: Vec<ScopePredicate>,
    /// How many at most, the newest first.
    limit: Option<usize>,
    /// Whether the page is not all there is when there are that many.
    is_scan: bool,
}

impl<'a> Rows<'a> {
    pub(super) fn of(table: &'static str, columns: &'a [&'static str]) -> Self {
        Self {
            table,
            columns,
            query: Map::new(),
            narrowed_by: Vec::new(),
            limit: None,
            is_scan: false,
        }
    }

    /// Those whose `column` holds `value`, or what `value` asks for.
    pub(super) fn with(mut self, column: &str, value: Value) -> Self {
        self.query.insert(column.to_string(), value);
        self
    }

    /// Those made at `start` or later.
    pub(super) fn since(self, start: DateTime<Utc>) -> Self {
        let start = to_iso_string(start);
        self.with(
            "createdAt",
            json!({ "_type": "GreaterThanOrEqual", "value": start }),
        )
    }

    pub(super) fn narrowed_by(mut self, condition: ScopePredicate) -> Self {
        self.narrowed_by.push(condition);
        self
    }

    /// The newest `limit` of them.
    pub(super) fn newest(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// The newest `limit` of them. The page says that it is not all when there may be more.
    pub(super) fn scan(self, limit: usize) -> Self {
        Self {
            is_scan: true,
            ..self.newest(limit)
        }
    }
}

/// The incidents, or the alerts, that the project has.
pub(super) fn subject_rows(kind: SubjectKind) -> Rows<'static> {
    match kind {
        SubjectKind::Incident => Rows::of(kind.table(), &INCIDENT_COLUMNS),
        SubjectKind::Alert => Rows::of(kind.table(), &ALERT_COLUMNS),
    }
}

/// Asks for a column that holds one of `values`.
pub(super) fn any_of<T: Serialize>(values: &[T]) -> Value {
    json!({ "_type": "Includes", "value": values })
}

/// Asks for a column that is set.
pub(super) fn is_set() -> Value {
    json!({ "_type": "NotNull" })
}

/// Asks for a column that is not set.
pub(super) fn is_not_set() -> Value {
    json!({ "_type": "IsNull" })
}

/// The reads of one page.
pub(super) struct Reads<'a> {
    pub(super) by: &'a PageReader,
    /// Whether there may be more than was read.
    pub(super) is_partial: bool,
}

impl<'a> Reads<'a> {
    pub(super) const fn by(reader: &'a PageReader) -> Self {
        Self {
            by: reader,
            is_partial: false,
        }
    }

    /// The rows, whoever opened the page.
    pub(super) async fn own(&mut self, rows: Rows<'_>) -> Result<Vec<PgRow>, DbError> {
        self.read(rows, InteractionProps::root_no_hooks()).await
    }

    /// Those of the rows that the reader may see.
    pub(super) async fn readable(&mut self, rows: Rows<'_>) -> Result<Vec<PgRow>, DbError> {
        Ok(self.permitted(rows).await?.unwrap_or_default())
    }

    /// The same; `None` when they may not read the table at all.
    pub(super) async fn permitted(
        &mut self,
        rows: Rows<'_>,
    ) -> Result<Option<Vec<PgRow>>, DbError> {
        match self.read(rows, self.by.props.clone()).await {
            Ok(rows) => Ok(Some(rows)),
            Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn read(
        &mut self,
        rows: Rows<'_>,
        props: InteractionProps,
    ) -> Result<Vec<PgRow>, DbError> {
        let mut find = FindBy::new(self.in_project(rows.query), props);
        let columns = rows.columns.iter();
        let select = columns.map(|column| ((*column).to_string(), Value::Bool(true)));
        find.select = Some(select.collect());
        find.sort = Some(Map::from_iter([("createdAt".to_string(), json!("DESC"))]));
        find.narrowed_by = rows.narrowed_by;
        if let Some(limit) = rows.limit {
            find.limit = u32::try_from(limit).unwrap_or(u32::MAX);
        }
        let found = self.by.service.find_with(table(rows.table)?, find).await?;
        self.is_partial |=
            rows.is_scan && rows.limit.is_some_and(|limit| found.rows.len() >= limit);
        Ok(found.rows)
    }

    fn in_project(&self, mut query: Map<String, Value>) -> Map<String, Value> {
        query.insert("projectId".to_string(), json!(self.by.project_id));
        query
    }

    /// How many of the rows the reader may see.
    pub(super) async fn count(&self, rows: Rows<'_>) -> Result<u64, DbError> {
        let query = self.in_project(rows.query);
        let service = &self.by.service;
        let counted = service
            .count_by(table(rows.table)?, query, None, &self.by.props, false)
            .await?;
        Ok(counted.count)
    }

    /// Adds to the incidents of `subjects` the monitors that raised them, those the reader may not
    /// see too: they say which incidents are the same problem.
    pub(super) async fn add_monitors(
        &self,
        subjects: &mut HashMap<String, Subject>,
    ) -> Result<(), DbError> {
        let links = self
            .links(MONITORS_OF_INCIDENTS, subjects, SubjectKind::Incident)
            .await?;
        for (incident, monitor) in links {
            if let Some(incident) = subjects.get_mut(&incident) {
                incident.monitor_ids.push(monitor);
            }
        }
        Ok(())
    }

    /// What `sql` links the subjects of a kind to.
    pub(super) async fn links(
        &self,
        sql: &'static str,
        subjects: &HashMap<String, Subject>,
        kind: SubjectKind,
    ) -> Result<Vec<(String, String)>, DbError> {
        let of_kind = subjects.values().filter(|subject| subject.kind == kind);
        let ids: Vec<Uuid> = of_kind.filter_map(|subject| uuid(&subject.id)).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let links: Vec<(Uuid, Uuid)> = sqlx::query_as(sql)
            .bind(ids)
            .fetch_all(&self.by.pool)
            .await
            .map_err(failed)?;
        let text = |(from, to): (Uuid, Uuid)| (from.to_string(), to.to_string());
        Ok(links.into_iter().map(text).collect())
    }

    /// The commands of `ids` that failed and that the reader may see: how many, and the newest.
    pub(super) async fn failed_commands(
        &mut self,
        ids: &[String],
        subject_of: impl Fn(&PgRow) -> Option<SubjectLink>,
    ) -> Result<(i64, Vec<FailedCommand>), DbError> {
        if ids.is_empty() {
            return Ok((0, Vec::new()));
        }
        let mut columns = COMMAND_COLUMNS.to_vec();
        if self.may_read_what_a_command_ran()? {
            columns.extend(COMMAND_TEXT_COLUMNS);
        }
        let those = || {
            Rows::of("RunnerJob", &columns)
                .with("_id", any_of(ids))
                .with("status", json!("Failed"))
        };
        let newest = those().newest(MAX_FAILED_COMMANDS);
        let Some(newest) = self.permitted(newest).await? else {
            return Ok((0, Vec::new()));
        };
        let count = if newest.len() < MAX_FAILED_COMMANDS {
            newest.len() as u64
        } else {
            self.count(those()).await?
        };
        let commands = newest
            .iter()
            .filter_map(|job| failed_command(job, subject_of(job)));
        Ok((i64::try_from(count).unwrap_or(i64::MAX), commands.collect()))
    }

    pub(super) fn may_read_what_a_command_ran(&self) -> Result<bool, DbError> {
        let jobs = table("RunnerJob")?;
        Ok(may_read_columns(
            jobs,
            &COMMAND_TEXT_COLUMNS,
            &self.by.props,
        ))
    }

    /// Adds to the investigations of a page what their reports conclude, where the page says it.
    pub(super) async fn add_conclusions(&self, input: &mut Input) -> Result<(), DbError> {
        let runs = runs_needing_report(input);
        let runs: Vec<Uuid> = runs.iter().filter_map(|run| uuid(run)).collect();
        let mut conclusions = self.conclusions(&runs).await?;
        for run in &mut input.investigations {
            let conclusion = uuid(&run.ai_run_id).and_then(|id| conclusions.remove(&id));
            if let Some(conclusion) = conclusion {
                run.report_summary = conclusion.summary;
                run.next_step = conclusion.next_step;
            }
        }
        Ok(())
    }

    /// The runs that change code, of the project.
    pub(super) fn code_runs(&self) -> Runs<'_> {
        Runs {
            pool: &self.by.pool,
            project_id: self.by.project_id,
        }
    }

    pub(super) async fn conclusions(
        &self,
        runs: &[Uuid],
    ) -> Result<HashMap<Uuid, Conclusion>, DbError> {
        report_conclusions(&self.by.pool, self.by.project_id, runs)
            .await
            .map_err(failed)
    }

    /// The fix a row is. One that waits for a second person says whether the reader was the first.
    pub(super) fn fix(&self, row: &PgRow, subject_id: Option<String>) -> Option<Fix> {
        let stored = |column| row_text(row, column);
        let status = stored("status").and_then(|name| SuggestionStatus::from_value(&name));
        let verified = stored("verificationStatus");
        let reader = self.by.props.user_id.as_deref().and_then(uuid);
        let first = row_uuid(row.get("firstApprovedByUserId"));
        Some(Fix {
            status,
            verification_status: verified.and_then(|name| VerificationStatus::from_value(&name)),
            created_at: row_time(row, "createdAt")?,
            approved_at: row_time(row, "approvedAt"),
            approved_from: stored("approvedFrom"),
            subject_id,
            is_first_approved_by_reader: status == Some(SuggestionStatus::Suggested)
                && first.is_some()
                && first == reader,
        })
    }
}

/// The incident or alert a row is.
pub(super) fn subject(kind: SubjectKind, row: &PgRow) -> Option<Subject> {
    let (number, number_with_prefix) = match kind {
        SubjectKind::Incident => ("incidentNumber", "incidentNumberWithPrefix"),
        SubjectKind::Alert => ("alertNumber", "alertNumberWithPrefix"),
    };
    Some(Subject {
        kind,
        id: id_in(row, "_id")?,
        title: row_text(row, "title"),
        number: row.get(number).and_then(Value::as_i64),
        number_with_prefix: row_text(row, number_with_prefix),
        monitor_ids: id_in(row, "monitorId").into_iter().collect(),
        service_ids: Vec::new(),
        series_labels: row.get("seriesLabels").and_then(Value::as_object).cloned(),
        created_at: row_time(row, "createdAt"),
    })
}

/// The investigation a row is.
pub(super) fn investigation(row: &PgRow, subject_id: Option<String>) -> Option<Investigation> {
    Some(Investigation {
        ai_run_id: id_in(row, "_id")?,
        status: row_text(row, "status"),
        created_at: row_time(row, "createdAt")?,
        completed_at: row_time(row, "completedAt"),
        tldr: row_text(row, "analysisTldr"),
        report_summary: None,
        next_step: None,
        human_verdict: row_text(row, "humanVerdict"),
        auto_grade: row_text(row, "autoGrade"),
        subject_id,
    })
}

/// Whether an investigation completed without a short summary of its own, so that only its report
/// says what it found.
pub(super) fn lacks_summary(run: &Investigation) -> bool {
    has_completed(run.status.as_deref()) && run.tldr.is_none() && run.subject_id.is_some()
}

fn failed_command(job: &PgRow, subject: Option<SubjectLink>) -> Option<FailedCommand> {
    let error = row_text(job, "errorMessage");
    Some(FailedCommand {
        id: id_in(job, "_id")?,
        at: row_time(job, "completedAt").or_else(|| row_time(job, "createdAt"))?,
        command: command_of(job),
        exit_code: job.get("exitCode").and_then(Value::as_i64),
        error_message: error.and_then(|text| clipped(&text, MAX_TEXT_LENGTH)),
        origin: row_text(job, "origin"),
        subject,
    })
}

/// What a command ran, as its runner shows it (`getJobCommand`).
pub(super) fn command_of(job: &PgRow) -> Option<String> {
    let named = |key: &str| job.get("payload")?.get(key)?.as_str();
    let script = job.get("script").and_then(Value::as_str);
    let ran = [named("displayCommand"), named("command"), script];
    ran.into_iter()
        .flatten()
        .find_map(|text| clipped(text, MAX_COMMAND_LENGTH))
}

/// `text` without the space around it, at most `max` characters of it; `None` when it says nothing.
pub(super) fn clipped(text: &str, max: usize) -> Option<String> {
    let text = js::trim(text);
    if text.is_empty() {
        return None;
    }
    if js::length(text) <= max {
        return Some(text.to_string());
    }
    let start = js::slice(text, max.saturating_sub(1)).trim_end();
    Some(format!("{start}\u{2026}"))
}

/// The rows of several reads, each row once.
pub(super) fn once(reads: impl IntoIterator<Item = Vec<PgRow>>) -> Vec<PgRow> {
    let mut seen = HashSet::new();
    reads
        .into_iter()
        .flatten()
        .filter(|row| id_in(row, "_id").is_some_and(|id| seen.insert(id)))
        .collect()
}

/// The id a column of a row holds.
pub(super) fn id_in(row: &PgRow, column: &str) -> Option<String> {
    row_uuid(row.get(column)).map(|id| id.to_string())
}

/// The ids the rows hold in `column`, each once.
pub(super) fn ids_in(rows: &[PgRow], column: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    rows.iter()
        .filter_map(|row| id_in(row, column))
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

pub(super) fn uuid(id: &str) -> Option<Uuid> {
    Uuid::parse_str(id).ok()
}

pub(super) fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("there is no table {name}")))
}

pub(super) fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!("what OneUptime AI did could not be read: {error}"))
}
