//! What AI Results read (Node's `AiOutcomesReader`): each part as the person who asks may read it,
//! and only what is about incidents and alerts they may read. A part they may not read is left
//! out, never told as zeros. Investigations and the tasks of pull requests are read as OneUptime
//! itself: which of them count is up to the incident or alert they are about.

use super::{
    is_in_outcomes_window, outcomes_clip_text, outcomes_window_start, AI_OUTCOMES_SCAN_LIMIT,
};
use crate::ai_outcomes_data_security::{is_web_address, CANNOT_READ_PART_MESSAGE};
use crate::state::DomainError;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::activity_insights::{report_conclusions, PageReader, SubjectLink};
use ou_ai::investigation_card::SubjectKind;
use ou_db_pg::{find_table, relation_id, DbError, InteractionProps, PgRow};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use uuid::Uuid;

/// How much of a record's text travels with it (`AI_OUTCOMES_RECORDS_TEXT_MAX_LENGTH`).
pub(crate) const RECORDS_TEXT_MAX_LENGTH: usize = 300;

/// Node's `readIfPermitted`: a read the caller may not make (`NotAuthorizedException`,
/// `PaymentRequiredException`) is `None`; any other failure fails the request.
pub(crate) fn permitted<T>(result: Result<T, DbError>) -> Result<Option<T>, DomainError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// A moment as the database service hands it: ISO text, or a date on the wire.
pub(crate) fn date_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = match value? {
        Value::String(text) => text.as_str(),
        Value::Object(wire) => wire.get("value")?.as_str()?,
        _ => return None,
    };
    DateTime::parse_from_rfc3339(text.trim())
        .map(|at| at.with_timezone(&Utc))
        .ok()
}

/// A row's id, or a reference's, lower-cased.
pub(crate) fn id_of(value: Option<&Value>) -> Option<String> {
    relation_id::read(value?).map(|id| id.to_lowercase())
}

/// A row's text, when it has some.
pub(crate) fn text_of(row: &Map<String, Value>, column: &str) -> Option<String> {
    row.get(column)
        .and_then(Value::as_str)
        .map(ToString::to_string)
}

/// A moment as Node's `toISOString` writes it: UTC, to the millisecond.
pub(crate) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `QueryHelper.inBetween(start, end)`, or `greaterThanEqualTo(start)` with no end.
pub(crate) fn window_query(start: DateTime<Utc>, end: Option<DateTime<Utc>>) -> Value {
    match end {
        Some(end) => {
            json!({ "_type": "InBetween", "startValue": iso(start), "endValue": iso(end) })
        }
        None => json!({ "_type": "GreaterThanOrEqual", "value": iso(start) }),
    }
}

/// `QueryHelper.any(ids)`.
pub(crate) fn any_of(ids: &[String]) -> Value {
    json!({ "_type": "Includes", "value": ids })
}

/// `AiOutcomesRecords`: `nextSkip` follows the rows the page took, listed or not.
pub(crate) fn records_page(
    part: &str,
    outcome: &str,
    total: usize,
    skip: usize,
    taken: usize,
    records: Vec<Value>,
) -> Value {
    json!({
        "part": part,
        "outcome": outcome,
        "total": total,
        "records": records,
        "nextSkip": if skip + taken < total { json!(skip + taken) } else { Value::Null },
    })
}

/// A part of AI Results that is about incidents and alerts (`AiOutcomesPart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutcomePart {
    /// The pages held for OneUptime AI.
    Pages,
    /// The fixes it ran.
    RemediationFixes,
    /// The pull requests of its fixes that merged.
    PullRequestFixes,
    /// What it found in its completed investigations.
    RootCauses,
}

impl OutcomePart {
    /// All of them.
    pub(crate) const ALL: [Self; 4] = [
        Self::Pages,
        Self::RemediationFixes,
        Self::PullRequestFixes,
        Self::RootCauses,
    ];

    /// What a request and an answer call it.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Pages => "pages",
            Self::RemediationFixes => "remediationFixes",
            Self::PullRequestFixes => "pullRequestFixes",
            Self::RootCauses => "rootCauses",
        }
    }

    /// The part a request calls `name`.
    pub(crate) fn of_request(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|part| part.name() == name)
    }

    const fn table(self) -> &'static str {
        match self {
            Self::Pages => "OnCallDutyPolicyExecutionLog",
            Self::RemediationFixes => "AutoRemediationSuggestion",
            Self::PullRequestFixes => "AIAgentTaskPullRequest",
            Self::RootCauses => "AIRun",
        }
    }

    /// Which rows of its table count.
    fn counted_rows(self) -> Map<String, Value> {
        let is_set = json!({ "_type": "NotNull" });
        let asked = match self {
            Self::Pages => vec![("aiHoldOutcome", is_set)],
            Self::RemediationFixes => vec![("verificationStatus", is_set)],
            Self::PullRequestFixes => vec![("productionStatus", is_set)],
            Self::RootCauses => vec![
                ("runType", json!("Investigation")),
                ("status", json!("Completed")),
            ],
        };
        let asked = asked.into_iter();
        asked
            .map(|(column, value)| (column.to_string(), value))
            .collect()
    }

    /// What is read of a row to count it.
    const fn columns(self) -> &'static [&'static str] {
        match self {
            Self::Pages => &[
                "_id",
                "createdAt",
                "aiHoldOutcome",
                "triggeredByIncidentId",
                "triggeredByAlertId",
            ],
            Self::RemediationFixes => &[
                "_id",
                "createdAt",
                "verificationStatus",
                "incidentId",
                "alertId",
            ],
            Self::PullRequestFixes => &[
                "_id",
                "createdAt",
                "productionStatus",
                "productionCheck",
                "aiRunId",
            ],
            Self::RootCauses => &[
                "_id",
                "createdAt",
                "autoGrade",
                "humanVerdict",
                "modelName",
                "triggeredByIncidentId",
                "triggeredByAlertId",
            ],
        }
    }

    /// What more its record tells of a row.
    const fn record_columns(self) -> &'static [&'static str] {
        match self {
            Self::Pages => &[],
            Self::RemediationFixes => &["runbookNameSnapshot", "suggestionType"],
            Self::PullRequestFixes => &["title", "pullRequestNumber", "pullRequestUrl"],
            Self::RootCauses => &["analysisTldr"],
        }
    }

    /// What each word that its column may hold counts under.
    pub(super) const fn outcomes(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Pages => &[
                ("Holding", "holding"),
                ("Resolved by AI", "resolvedByAi"),
                ("Recovered on its own", "recoveredOnItsOwn"),
                ("Handled by a person", "handledByPerson"),
                ("Handed off", "handedOff"),
                ("Hold time ran out", "holdTimeRanOut"),
                ("Page now pressed", "pageNowPressed"),
            ],
            Self::RemediationFixes => &[
                ("Verified", "verified"),
                ("Failed", "failed"),
                ("Pending", "pending"),
                ("Skipped", "skipped"),
            ],
            Self::PullRequestFixes => &[
                ("Verified", "verified"),
                ("Regressed", "regressed"),
                ("Watching", "watching"),
                ("AwaitingDeploy", "awaitingDeploy"),
                ("Unverifiable", "unverifiable"),
            ],
            // The grade OneUptime gives a finding.
            Self::RootCauses => &[
                ("Match", "confirmed"),
                ("Partial", "partial"),
                ("Mismatch", "wrong"),
            ],
        }
    }

    /// What a row counts under; `None` for one that counts under nothing yet.
    fn outcome_of(self, row: &PgRow) -> Option<&'static str> {
        let stored = |column: &str| row.get(column).and_then(Value::as_str);
        let column = match self {
            Self::Pages => "aiHoldOutcome",
            Self::RemediationFixes => "verificationStatus",
            Self::PullRequestFixes => "productionStatus",
            // What a person says of a finding counts before its grade.
            Self::RootCauses => match stored("humanVerdict") {
                Some("Confirmed") => return Some("confirmed"),
                Some("Rejected") => return Some("wrong"),
                _ => "autoGrade",
            },
        };
        let stored = stored(column)?;
        let mut outcomes = self.outcomes().iter();
        let found = outcomes.find(|(name, _)| *name == stored);
        found.map(|(_, outcome)| *outcome)
    }
}

/// An incident or an alert, by its id.
pub(crate) type SubjectId = (SubjectKind, String);

/// The incident or alert a row names in these columns. One that names both is the incident's.
fn subject_in(row: &PgRow, incident: &str, alert: &str) -> Option<SubjectId> {
    let named = |kind: SubjectKind, column: &str| Some((kind, id_of(row.get(column))?));
    named(SubjectKind::Incident, incident).or_else(|| named(SubjectKind::Alert, alert))
}

/// A row that AI Results count.
#[derive(Debug, Clone)]
pub(crate) struct CountedRow {
    pub(crate) id: String,
    /// When it was made: the week it counts in.
    pub(crate) created_at: DateTime<Utc>,
    /// When the work on it started: on a pull request, with its task.
    pub(crate) started_at: DateTime<Utc>,
    /// The incident or alert it is about. Only a pull request may be about neither.
    pub(crate) subject: Option<SubjectId>,
    /// What it counts under; `None` for one that counts under nothing yet.
    pub(crate) outcome: Option<&'static str>,
    /// All that was read of it.
    pub(crate) columns: PgRow,
}

impl CountedRow {
    /// The row of a part. A pull request is about what its task, one of `tasks`, is about.
    pub(super) fn of(
        part: OutcomePart,
        row: PgRow,
        tasks: &HashMap<String, PgRow>,
    ) -> Option<Self> {
        let created_at = date_of(row.get("createdAt"))?;
        let mut started_at = created_at;
        let of_run = |run: &PgRow| subject_in(run, "triggeredByIncidentId", "triggeredByAlertId");
        let subject = match part {
            OutcomePart::Pages | OutcomePart::RootCauses => of_run(&row),
            OutcomePart::RemediationFixes => subject_in(&row, "incidentId", "alertId"),
            OutcomePart::PullRequestFixes => {
                let task = id_of(row.get("aiRunId")).and_then(|run| tasks.get(&run));
                let asked_at = task.and_then(|task| date_of(task.get("createdAt")));
                started_at = asked_at.unwrap_or(created_at);
                let is_fix = |task: &&PgRow| text_of(task, "runType").as_deref() == Some("CodeFix");
                task.filter(is_fix).and_then(of_run)
            }
        };
        Some(Self {
            id: id_of(row.get("_id"))?,
            created_at,
            started_at,
            subject,
            outcome: part.outcome_of(&row),
            columns: row,
        })
    }

    /// The record that lists it, without the finding of an investigation that kept none.
    fn record(&self, part: OutcomePart, subject: Option<&SubjectLink>) -> Map<String, Value> {
        let text = |column| text_of(&self.columns, column).filter(|text| !text.is_empty());
        let short = |column| {
            let text = text_of(&self.columns, column)?;
            outcomes_clip_text(&text, RECORDS_TEXT_MAX_LENGTH)
        };
        let mut record = Map::from_iter([
            ("id".to_string(), json!(self.id)),
            ("at".to_string(), json!(iso(self.created_at))),
        ]);
        let mut say = |name: &str, value: Option<Value>| {
            if let Some(value) = value {
                record.insert(name.to_string(), value);
            }
        };
        say("subject", subject.map(|subject| json!(subject)));
        match part {
            OutcomePart::Pages => {}
            OutcomePart::RemediationFixes => {
                say("runbookName", short("runbookNameSnapshot").map(Value::from));
                say("suggestionType", text("suggestionType").map(Value::from));
            }
            OutcomePart::PullRequestFixes => {
                let number = self.columns.get("pullRequestNumber");
                let number = number.filter(|number| number.is_number());
                say("pullRequestNumber", number.cloned());
                say("pullRequestTitle", short("title").map(Value::from));
                let url = text("pullRequestUrl").filter(|url| is_web_address(url));
                say("pullRequestUrl", url.map(Value::from));
            }
            OutcomePart::RootCauses => {
                say("summary", short("analysisTldr").map(Value::from));
                say("humanVerdict", text("humanVerdict").map(Value::from));
                say("autoGrade", text("autoGrade").map(Value::from));
            }
        }
        record
    }
}

/// The rows AI Results count.
#[derive(Debug, Default)]
pub(crate) struct OutcomeRows {
    /// The rows of each part that the caller may read.
    pub(crate) parts: Vec<(OutcomePart, Vec<CountedRow>)>,
    /// The incidents and alerts they are about.
    pub(crate) subjects: HashMap<SubjectId, SubjectLink>,
    /// Whether there were more rows of a part than are read.
    pub(crate) is_partial: bool,
}

impl OutcomeRows {
    /// The rows of `part`; `None` when the caller may not read them.
    pub(super) fn of(&self, part: OutcomePart) -> Option<&[CountedRow]> {
        let found = self.parts.iter().find(|(of, _)| *of == part);
        found.map(|(_, rows)| rows.as_slice())
    }

    /// How many rows of `part` count under `outcome` in the window that ends at `window_end`, and
    /// a page of their records, the newest first. `None` when the caller may not read them.
    pub(super) fn records(
        &self,
        part: OutcomePart,
        outcome: &str,
        window_end: DateTime<Utc>,
        page: Range<usize>,
    ) -> Option<(usize, Vec<Map<String, Value>>)> {
        let mut counted: Vec<&CountedRow> = self
            .of(part)?
            .iter()
            .filter(|row| {
                row.outcome == Some(outcome) && is_in_outcomes_window(window_end, row.created_at)
            })
            .collect();
        counted.sort_by(|a, b| {
            let newest_first = b.created_at.cmp(&a.created_at);
            newest_first.then_with(|| a.id.cmp(&b.id))
        });
        let total = counted.len();
        let page = counted.into_iter().skip(page.start).take(page.len());
        let records = page.map(|row| {
            let subject = row.subject.as_ref().and_then(|id| self.subjects.get(id));
            row.record(part, subject)
        });
        Some((total, records.collect()))
    }
}

/// The reads of AI Results, as one caller may make them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OutcomeReads<'a> {
    /// Who asks, and what is read.
    pub(crate) by: &'a PageReader,
}

impl OutcomeReads<'_> {
    /// One read of `table`, newest first by `sort` when given, as the caller or as OneUptime.
    pub(crate) async fn find(
        &self,
        table: &str,
        query: Map<String, Value>,
        columns: &[&str],
        sort: Option<&str>,
        limit: usize,
        as_root: bool,
    ) -> Result<Vec<PgRow>, DbError> {
        let descriptor = find_table(table)
            .ok_or_else(|| DbError::Database(format!("The schema has no table {table}.")))?;
        let select: Map<String, Value> = columns
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let sort = sort.map(|column| Map::from_iter([(column.to_string(), json!("DESC"))]));
        let root = InteractionProps::root();
        let props = if as_root { &root } else { &self.by.props };
        let mut query = query;
        query.insert("projectId".to_string(), json!(self.by.project_id));
        let found = self
            .by
            .service
            .find_by(
                descriptor,
                query,
                Some(&select),
                sort.as_ref(),
                0,
                u32::try_from(limit.max(1)).unwrap_or(u32::MAX),
                props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// `readCountedRows`: the rows of `parts` made since `start`, up to `end` when there is one,
    /// that are about what the caller may read, with what their records tell when it is asked for.
    pub(crate) async fn counted_rows(
        &self,
        parts: &[OutcomePart],
        start: DateTime<Utc>,
        end: Option<DateTime<Utc>>,
        with_records: bool,
    ) -> Result<OutcomeRows, DomainError> {
        let mut rows = OutcomeRows::default();
        for part in parts.iter().copied() {
            let mut query = part.counted_rows();
            query.insert("createdAt".to_string(), window_query(start, end));
            let mut columns = part.columns().to_vec();
            if with_records {
                columns.extend(part.record_columns());
            }
            let as_root = part == OutcomePart::RootCauses;
            let (newest, limit) = (Some("createdAt"), AI_OUTCOMES_SCAN_LIMIT);
            let found = self
                .find(part.table(), query, &columns, newest, limit, as_root)
                .await;
            // Nothing keeps OneUptime itself from a read: that one failed.
            let found = if as_root {
                found?
            } else if let Some(found) = permitted(found)? {
                found
            } else {
                continue;
            };
            rows.is_partial |= found.len() >= limit;
            let tasks = if part == OutcomePart::PullRequestFixes {
                self.fix_tasks(&found).await?
            } else {
                HashMap::new()
            };
            let counted = found.into_iter();
            let counted = counted.filter_map(|row| CountedRow::of(part, row, &tasks));
            rows.parts.push((part, counted.collect()));
        }

        let all = rows.parts.iter().flat_map(|(_, rows)| rows);
        let ids = all.filter_map(|row| row.subject.as_ref()).collect();
        let subjects = self.subjects(ids).await?;
        // A pull request may fix what is no incident and no alert.
        let may_be_about_neither = |part: OutcomePart| part == OutcomePart::PullRequestFixes;
        let reads_subjects = subjects.is_some();
        rows.subjects = subjects.unwrap_or_default();
        rows.parts
            .retain(|(part, _)| reads_subjects || may_be_about_neither(*part));
        for (part, counted) in &mut rows.parts {
            counted.retain(|row| match &row.subject {
                Some(subject) => rows.subjects.contains_key(subject),
                None => may_be_about_neither(*part),
            });
        }
        Ok(rows)
    }

    /// The incidents and alerts of `ids` that the caller may read. `None` when they may read
    /// neither incidents nor alerts.
    async fn subjects(
        &self,
        ids: HashSet<&SubjectId>,
    ) -> Result<Option<HashMap<SubjectId, SubjectLink>>, DomainError> {
        let mut subjects = None;
        for kind in [SubjectKind::Incident, SubjectKind::Alert] {
            let of_kind = ids.iter().filter(|(of, _)| *of == kind);
            let of_kind: Vec<String> = of_kind.map(|(_, id)| id.clone()).collect();
            if let Some(links) = self.by.links_to(kind, &of_kind).await? {
                let links = links.into_iter().map(|(id, link)| ((kind, id), link));
                subjects.get_or_insert_with(HashMap::new).extend(links);
            }
        }
        Ok(subjects)
    }

    /// `readFixTaskRuns`: the task of each pull request, by the run that opened it. A later turn
    /// names no incident and no alert; the first turn of its task does.
    async fn fix_tasks(
        &self,
        pull_requests: &[PgRow],
    ) -> Result<HashMap<String, PgRow>, DomainError> {
        let runs = self.runs_named_by(pull_requests.iter(), "aiRunId").await?;
        let tasks = self.runs_named_by(runs.values(), "codeTaskId").await?;
        let first_turn = |run: PgRow| {
            let task = id_of(run.get("codeTaskId")).and_then(|task| tasks.get(&task));
            task.cloned().unwrap_or(run)
        };
        let runs = runs.into_iter();
        Ok(runs.map(|(id, run)| (id, first_turn(run))).collect())
    }

    /// The AI runs that `column` of these rows names, by id.
    async fn runs_named_by<'r>(
        &self,
        rows: impl Iterator<Item = &'r PgRow>,
        column: &str,
    ) -> Result<HashMap<String, PgRow>, DomainError> {
        let ids: HashSet<String> = rows.filter_map(|row| id_of(row.get(column))).collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids: Vec<String> = ids.into_iter().collect();
        let query = Map::from_iter([("_id".to_string(), any_of(&ids))]);
        let columns = [
            "_id",
            "createdAt",
            "runType",
            "triggeredByIncidentId",
            "triggeredByAlertId",
            "codeTaskId",
        ];
        let runs = self
            .find("AIRun", query, &columns, None, ids.len(), true)
            .await?;
        let by_id = |run: PgRow| Some((id_of(run.get("_id"))?, run));
        Ok(runs.into_iter().filter_map(by_id).collect())
    }

    /// `readRecords`: the rows of `part` that count under `outcome` in the window that ends at
    /// `window_end`, the newest first, `page_size` at a time, each with what the caller may see of
    /// it. `total` is the number itself. Refused when the caller may not read what it counts.
    pub(crate) async fn records(
        &self,
        part: OutcomePart,
        outcome: &str,
        window_end: DateTime<Utc>,
        skip: usize,
        page_size: usize,
    ) -> Result<Value, DomainError> {
        let start = outcomes_window_start(window_end);
        let rows = self
            .counted_rows(&[part], start, Some(window_end), true)
            .await?;
        let page = skip..skip.saturating_add(page_size);
        let (total, mut records) = rows
            .records(part, outcome, window_end, page)
            .ok_or_else(|| DomainError::NotAuthorized(CANNOT_READ_PART_MESSAGE.to_string()))?;
        if part == OutcomePart::RootCauses {
            self.add_report_summaries(&mut records).await?;
        }
        let taken = records.len();
        let records = records.into_iter().map(Value::Object).collect();
        Ok(records_page(
            part.name(),
            outcome,
            total,
            skip,
            taken,
            records,
        ))
    }

    /// Adds the summary its report opens with to the record of an investigation that kept no short
    /// one.
    async fn add_report_summaries(
        &self,
        records: &mut [Map<String, Value>],
    ) -> Result<(), DomainError> {
        let run_of = |record: &Map<String, Value>| {
            let id = record.get("id").and_then(Value::as_str)?;
            Uuid::parse_str(id).ok()
        };
        let without = records
            .iter()
            .filter(|record| !record.contains_key("summary"));
        let without: Vec<Uuid> = without.filter_map(run_of).collect();
        let conclusions = report_conclusions(&self.by.pool, self.by.project_id, &without)
            .await
            .map_err(|error| {
                DbError::Database(format!("the reports could not be read: {error}"))
            })?;
        for record in records {
            let conclusion = run_of(record).and_then(|run| conclusions.get(&run));
            let summary = conclusion.and_then(|conclusion| conclusion.summary.as_deref());
            let summary =
                summary.and_then(|text| outcomes_clip_text(text, RECORDS_TEXT_MAX_LENGTH));
            if let Some(summary) = summary {
                record.insert("summary".to_string(), json!(summary));
            }
        }
        Ok(())
    }
}
