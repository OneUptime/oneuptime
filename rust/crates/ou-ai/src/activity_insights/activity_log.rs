//! The record of what OneUptime AI did about a project's incidents, or about its alerts: its
//! investigations, the fixes and pull requests it proposed and the commands it ran, the newest
//! first, a page at a time (Node's `IncidentAlertAiLogsReader`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_db_pg::{DbError, PgRow};
use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::answer::{iso, iso_if_set};
use super::read_project::{fix_task_rows, FIX, RUN};
use super::reads::{
    any_of, clipped, command_of, id_in, ids_in, uuid, PageReader, Reads, Rows,
    INVESTIGATION_COLUMNS, MAX_TEXT_LENGTH,
};
use super::{has_completed, SubjectLink};
use crate::code_task::present::production_report;
use crate::daily_limits::to_iso_string;
use crate::investigation_card::SubjectKind;
use crate::unified_approval::{row_text, row_time};

/// The most entries of a page. It has more only when several were made in its last millisecond.
const PAGE_SIZE: usize = 50;

/// How many of a kind one read takes.
const READ_SIZE: usize = 100;

/// How often a page reads on that is not full yet: what it read may be about incidents or alerts
/// the reader may not see.
const MAX_READS: usize = 3;

const FIX_COLUMNS: [&str; 11] = [
    "_id",
    "createdAt",
    "status",
    "executionMode",
    "suggestionType",
    "rationaleMarkdown",
    "verificationStatus",
    "runbookNameSnapshot",
    "ruleNameSnapshot",
    "incidentId",
    "alertId",
];

const COMMAND_COLUMNS: [&str; 10] = [
    "_id",
    "createdAt",
    "status",
    "origin",
    "aiRunId",
    "autoRemediationSuggestionId",
    "payload",
    "script",
    "exitCode",
    "errorMessage",
];

/// Where a command of OneUptime AI comes from (`RunnerJobOrigin`). A call of an external MCP
/// server that a run sends through a Runner comes from elsewhere, and is no command.
pub(super) const COMMAND_ORIGINS: [&str; 2] = ["AiInvestigation", "AiRemediation"];

/// What an entry is of. Those of one millisecond are listed in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum LogKind {
    /// An investigation.
    Investigation,
    /// A fix it proposed.
    Fix,
    /// A pull request it was asked for.
    FixTask,
    /// A command it ran.
    Command,
}

impl LogKind {
    /// All of them.
    pub const ALL: [Self; 4] = [Self::Investigation, Self::Fix, Self::FixTask, Self::Command];

    /// What a request and an answer call it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Investigation => "Investigation",
            Self::Fix => "Fix",
            Self::FixTask => "FixTask",
            Self::Command => "Command",
        }
    }

    /// The kind a request calls `name`.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
}

/// An entry of the record.
#[derive(Debug, Clone, Serialize)]
struct LogEntry {
    kind: LogKind,
    id: String,
    #[serde(serialize_with = "iso")]
    at: DateTime<Utc>,
    subject: SubjectLink,
    /// What else there is to say of it, by the names the pages read.
    #[serde(flatten)]
    says: BTreeMap<&'static str, Value>,
}

impl LogEntry {
    /// Says `value` under `name`, instead of what it said there.
    fn say(&mut self, name: &'static str, value: Option<Value>) {
        match value {
            Some(value) => self.says.insert(name, value),
            None => self.says.remove(name),
        };
    }

    /// Whether only its report says what an investigation found.
    fn lacks_summary(&self) -> bool {
        self.kind == LogKind::Investigation
            && has_completed(self.says.get("status").and_then(Value::as_str))
            && !self.says.contains_key("summary")
    }
}

/// A page of the record (`Common/Types/AI/IncidentAlertAiLogs.ts`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityLog {
    subject_kind: SubjectKind,
    entries: Vec<LogEntry>,
    /// The next page is what came before. `None` when there is nothing older.
    #[serde(serialize_with = "iso_if_set")]
    next_before: Option<DateTime<Utc>>,
    /// The kinds the reader may not see.
    hidden_kinds: BTreeSet<LogKind>,
}

impl ActivityLog {
    /// A page without entries.
    const fn nothing(subject_kind: SubjectKind) -> Self {
        Self {
            subject_kind,
            entries: Vec::new(),
            next_before: None,
            hidden_kinds: BTreeSet::new(),
        }
    }
}

/// What one read found of a kind.
struct Found {
    entries: Vec<LogEntry>,
    /// When the oldest row of the read was made, if there may be more behind it.
    more_from: Option<DateTime<Utc>>,
}

/// The page of what was read of every kind before `before`, and what the next page is before.
fn page_of(
    found: Vec<Found>,
    size: usize,
    before: Option<DateTime<Utc>>,
) -> (Vec<LogEntry>, Option<DateTime<Utc>>) {
    // A full read may have missed rows of the millisecond it ended in, so that one is the next
    // page's, for every kind. If the whole read was of one millisecond, the page goes past it.
    let oldest = found.iter().filter_map(|read| read.more_from).max();
    let from = oldest.map(|oldest| {
        let after = oldest + Duration::milliseconds(1);
        if before.is_some_and(|before| after >= before) {
            oldest
        } else {
            after
        }
    });
    let mut entries: Vec<LogEntry> = found.into_iter().flat_map(|read| read.entries).collect();
    entries.retain(|entry| {
        before.is_none_or(|before| entry.at < before) && from.is_none_or(|from| entry.at >= from)
    });
    entries.sort_by(|a, b| {
        let newest_first = b.at.cmp(&a.at).then(a.kind.cmp(&b.kind));
        newest_first.then_with(|| a.id.cmp(&b.id))
    });
    match entries.get(size.saturating_sub(1)).map(|entry| entry.at) {
        Some(last) if entries.len() > size => {
            entries.retain(|entry| entry.at >= last);
            (entries, Some(last))
        }
        _ => (entries, from),
    }
}

/// What a row says of itself.
fn said(kind: LogKind, row: &PgRow) -> BTreeMap<&'static str, Value> {
    let text = |column| row_text(row, column).map(Value::from);
    let short = |column| {
        let text = row_text(row, column)?;
        clipped(&text, MAX_TEXT_LENGTH).map(Value::from)
    };
    let time = |column| row_time(row, column).map(|at| Value::from(to_iso_string(at)));
    let number = |column: &str| row.get(column).filter(|value| value.is_number()).cloned();
    let said = match kind {
        LogKind::Investigation => vec![
            ("status", text("status")),
            ("completedAt", time("completedAt")),
            ("summary", short("analysisTldr")),
            ("humanVerdict", text("humanVerdict")),
            ("autoGrade", text("autoGrade")),
        ],
        LogKind::Fix => vec![
            ("status", text("status")),
            ("suggestionType", text("suggestionType")),
            ("executionMode", text("executionMode")),
            ("rationale", short("rationaleMarkdown")),
            ("verificationStatus", text("verificationStatus")),
            ("runbookName", short("runbookNameSnapshot")),
            ("ruleName", short("ruleNameSnapshot")),
        ],
        LogKind::FixTask => vec![
            ("status", text("status")),
            ("completedAt", time("completedAt")),
            ("taskNumber", number("taskNumber")),
            ("codeFixTaskType", text("codeFixTaskType")),
        ],
        LogKind::Command => vec![
            ("status", text("status")),
            ("command", command_of(row).map(Value::from)),
            ("commandOrigin", text("origin")),
            ("exitCode", number("exitCode")),
            ("errorMessage", short("errorMessage")),
        ],
    };
    let said = said.into_iter();
    said.filter_map(|(name, value)| Some((name, value?)))
        .collect()
}

/// When a row was made, to the millisecond: the pages are told apart by it.
fn made_at(row: &PgRow) -> Option<DateTime<Utc>> {
    row_time(row, "createdAt").map(|at| at.trunc_subsecs(3))
}

impl PageReader {
    /// A page of what OneUptime AI did about the project's incidents, or its alerts, before
    /// `before`: the entries of `kinds`, or of every kind when it names none.
    pub async fn activity_log(
        &self,
        about: SubjectKind,
        kinds: &[LogKind],
        before: Option<DateTime<Utc>>,
    ) -> Result<ActivityLog, DbError> {
        let mut reads = Reads::by(self);
        let mut page = ActivityLog::nothing(about);
        let mut before = before.map(|at| at.trunc_subsecs(3));
        for _ in 0..MAX_READS {
            let mut found = Vec::new();
            for kind in LogKind::ALL {
                if !kinds.is_empty() && !kinds.contains(&kind) {
                    continue;
                }
                match reads.entries_of(kind, about, before).await? {
                    Some(read) => found.push(read),
                    None => {
                        page.hidden_kinds.insert(kind);
                    }
                }
            }
            let left = PAGE_SIZE - page.entries.len();
            let (entries, next) = page_of(found, left, before);
            page.entries.extend(entries);
            page.next_before = next;
            before = next;
            if next.is_none() || page.entries.len() >= PAGE_SIZE {
                break;
            }
        }
        reads.add_newest_turns(&mut page.entries).await?;
        reads.add_report_summaries(&mut page.entries).await?;
        Ok(page)
    }
}

impl Reads<'_> {
    /// The newest entries of a kind before `before`; `None` when the reader may not see that kind.
    async fn entries_of(
        &mut self,
        kind: LogKind,
        about: SubjectKind,
        before: Option<DateTime<Utc>>,
    ) -> Result<Option<Found>, DbError> {
        let mut asked = match kind {
            LogKind::Investigation => RUN
                .narrow(Rows::of("AIRun", &INVESTIGATION_COLUMNS), about)
                .with("runType", json!("Investigation")),
            LogKind::Fix => FIX.narrow(Rows::of("AutoRemediationSuggestion", &FIX_COLUMNS), about),
            LogKind::FixTask => fix_task_rows(self.by, about),
            LogKind::Command => {
                Rows::of("RunnerJob", &COMMAND_COLUMNS).with("origin", any_of(&COMMAND_ORIGINS))
            }
        };
        if let Some(before) = before {
            let before = to_iso_string(before);
            asked = asked.with("createdAt", json!({ "_type": "LessThan", "value": before }));
        }
        let asked = asked.newest(READ_SIZE);
        let rows = match kind {
            LogKind::Investigation | LogKind::FixTask => Some(self.own(asked).await?),
            // The page tells of a command by what it ran.
            LogKind::Command if !self.may_read_what_a_command_ran()? => None,
            LogKind::Fix | LogKind::Command => self.permitted(asked).await?,
        };
        let Some(rows) = rows else { return Ok(None) };

        let subjects: Vec<Option<String>> = match kind {
            LogKind::Investigation | LogKind::FixTask => {
                rows.iter().map(|row| RUN.subject(about, row)).collect()
            }
            LogKind::Fix => rows.iter().map(|row| FIX.subject(about, row)).collect(),
            LogKind::Command => self.subjects_of_commands(about, &rows).await?,
        };
        let ids: BTreeSet<&String> = subjects.iter().flatten().collect();
        let ids: Vec<String> = ids.into_iter().cloned().collect();
        let links = if ids.is_empty() {
            HashMap::new()
        } else {
            self.by.links_to(about, &ids).await?.unwrap_or_default()
        };
        let entries = rows.iter().zip(&subjects).filter_map(|(row, subject)| {
            Some(LogEntry {
                kind,
                id: id_in(row, "_id")?,
                at: made_at(row)?,
                subject: links.get(subject.as_ref()?)?.clone(),
                says: said(kind, row),
            })
        });
        Ok(Some(Found {
            entries: entries.collect(),
            more_from: if rows.len() < READ_SIZE {
                None
            } else {
                rows.iter().filter_map(made_at).min()
            },
        }))
    }

    /// The incident, or the alert, each of these commands was run for: the one its fix is for, or
    /// else the one it was run to investigate.
    async fn subjects_of_commands(
        &mut self,
        about: SubjectKind,
        jobs: &[PgRow],
    ) -> Result<Vec<Option<String>>, DbError> {
        let columns = [
            "_id",
            "triggeredByIncidentId",
            "triggeredByAlertId",
            "triggeredByAutoRemediationSuggestionId",
        ];
        let runs = self
            .by_id("AIRun", &columns, ids_in(jobs, "aiRunId"))
            .await?;
        let run_of = |job: &PgRow| runs.get(&id_in(job, "aiRunId")?);
        let fix_of = |job: &PgRow| {
            let of_run = || id_in(run_of(job)?, "triggeredByAutoRemediationSuggestionId");
            id_in(job, "autoRemediationSuggestionId").or_else(of_run)
        };
        let fixes: BTreeSet<String> = jobs.iter().filter_map(fix_of).collect();
        let columns = ["_id", "incidentId", "alertId"];
        let fixes = self
            .by_id(
                "AutoRemediationSuggestion",
                &columns,
                fixes.into_iter().collect(),
            )
            .await?;
        let subject_of = |job: &PgRow| match fix_of(job) {
            Some(fix) => FIX.subject(about, fixes.get(&fix)?),
            None => RUN.subject(about, run_of(job)?),
        };
        Ok(jobs.iter().map(subject_of).collect())
    }

    /// These rows of a table by their id, whoever opened the page.
    async fn by_id(
        &mut self,
        table: &'static str,
        columns: &[&'static str],
        ids: Vec<String>,
    ) -> Result<HashMap<String, PgRow>, DbError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = Rows::of(table, columns).with("_id", any_of(&ids));
        let rows = self.own(rows).await?;
        let by_id = |row: PgRow| Some((id_in(&row, "_id")?, row));
        Ok(rows.into_iter().filter_map(by_id).collect())
    }

    /// Adds where each pull request stands: its task as its newest turn does, and what production
    /// shows since it merged.
    async fn add_newest_turns(&self, entries: &mut [LogEntry]) -> Result<(), DbError> {
        let of_kind = entries
            .iter()
            .filter(|entry| entry.kind == LogKind::FixTask);
        let tasks: Vec<Uuid> = of_kind.filter_map(|entry| uuid(&entry.id)).collect();
        let runs = self.code_runs();
        let replies = runs.replies_read(&tasks).await?;
        let pull_requests = runs.shown_pull_requests(&tasks).await?;
        for entry in entries {
            let Some(task) = uuid(&entry.id) else {
                continue;
            };
            let newest = replies.get(&task).and_then(|read| read.newest.as_ref());
            if let Some(turn) = newest {
                entry.say("status", turn.status.clone().map(Value::from));
                let completed_at = turn.completed_at.map(to_iso_string);
                entry.say("completedAt", completed_at.map(Value::from));
            }
            if let Some(pull_request) = pull_requests.get(&task) {
                entry.say("production", production_report(pull_request));
            }
        }
        Ok(())
    }

    /// Adds the summary its report opens with to an investigation without a short one.
    async fn add_report_summaries(&self, entries: &mut [LogEntry]) -> Result<(), DbError> {
        let without = entries.iter().filter(|entry| entry.lacks_summary());
        let without: Vec<Uuid> = without.filter_map(|entry| uuid(&entry.id)).collect();
        let mut conclusions = self.conclusions(&without).await?;
        for entry in entries {
            let conclusion = uuid(&entry.id).and_then(|id| conclusions.remove(&id));
            if let Some(summary) = conclusion.and_then(|conclusion| conclusion.summary) {
                let summary = clipped(&summary, MAX_TEXT_LENGTH);
                entry.say("reportSummary", summary.map(Value::from));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row of a kind made so many milliseconds after another moment.
    type Row = (LogKind, i64);

    fn at(millisecond: i64) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + Duration::milliseconds(millisecond)
    }

    /// The entries of these rows, named by their place.
    fn record(rows: impl IntoIterator<Item = Row>) -> Vec<LogEntry> {
        let entry = |(place, (kind, made)): (usize, Row)| LogEntry {
            kind,
            id: format!("{place:03}"),
            at: at(made),
            subject: SubjectLink {
                kind: SubjectKind::Incident,
                id: "incident".to_string(),
                title: None,
                number: None,
                number_with_prefix: None,
            },
            says: BTreeMap::new(),
        };
        rows.into_iter().enumerate().map(entry).collect()
    }

    /// What a read of `take` rows of each kind finds of `record` before a moment.
    fn read(record: &[LogEntry], take: usize, before: Option<DateTime<Utc>>) -> Vec<Found> {
        let of_kind = |kind| {
            let mut rows: Vec<LogEntry> = record
                .iter()
                .filter(|row| row.kind == kind && before.is_none_or(|before| row.at < before))
                .cloned()
                .collect();
            rows.sort_by_key(|row| std::cmp::Reverse(row.at));
            rows.truncate(take);
            Found {
                more_from: if rows.len() < take {
                    None
                } else {
                    rows.iter().map(|row| row.at).min()
                },
                entries: rows,
            }
        };
        LogKind::ALL.map(of_kind).into()
    }

    fn ids(entries: &[LogEntry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.id.as_str()).collect()
    }

    /// Turns the pages of `record` from the newest entry to the oldest.
    fn walked(record: &[LogEntry], take: usize, size: usize) -> Vec<LogEntry> {
        let mut listed = Vec::new();
        let mut before = None;
        for _ in 0..=record.len() {
            let (entries, next) = page_of(read(record, take, before), size, before);
            listed.extend(entries);
            before = next;
            if before.is_none() {
                break;
            }
        }
        listed
    }

    #[test]
    fn the_newest_entry_comes_first_and_those_of_one_moment_by_kind_and_id() {
        use LogKind::{Command, Fix, FixTask, Investigation};
        let record = record([
            (Command, 5),
            (FixTask, 5),
            (Fix, 5),
            (Investigation, 5),
            (Command, 5),
            (Command, 9),
        ]);
        let (page, next) = page_of(read(&record, 100, None), 50, None);
        assert_eq!(ids(&page), ["005", "003", "002", "001", "000", "004"]);
        assert_eq!(next, None);
    }

    #[test]
    fn a_page_ends_where_a_read_may_have_missed_rows() {
        use LogKind::{Command, Investigation};
        let record = record([
            (Command, 900),
            (Investigation, 800),
            (Command, 500),
            (Command, 400),
            (Investigation, 100),
        ]);
        let (page, next) = page_of(read(&record, 2, None), 50, None);
        assert_eq!(ids(&page), ["000", "001"]);
        assert_eq!(next, Some(at(501)));
    }

    #[test]
    fn a_page_keeps_the_entries_of_its_last_moment_together() {
        use LogKind::{Command, Fix};
        let record = record([(Fix, 30), (Fix, 20), (Command, 20), (Fix, 10)]);
        let (page, next) = page_of(read(&record, 100, None), 2, None);
        assert_eq!(ids(&page), ["000", "001", "002"]);
        assert_eq!(next, Some(at(20)));
        let (page, next) = page_of(read(&record, 100, next), 2, next);
        assert_eq!(ids(&page), ["003"]);
        assert_eq!(next, None);
    }

    #[test]
    fn every_entry_is_on_one_page_however_many_a_read_and_a_page_take() {
        // Some of one kind, and of different kinds, were made in one millisecond.
        let kinds = LogKind::ALL.into_iter().cycle();
        let record = record(kinds.zip(0..60).map(|(kind, row)| (kind, row * row % 23)));
        let (all, _) = page_of(read(&record, 100, None), 100, None);
        assert_eq!(all.len(), 60);
        for take in [8, 9, 20, 100] {
            for size in [1, 3, 10, 59, 60, 61] {
                let listed = walked(&record, take, size);
                assert_eq!(ids(&listed), ids(&all), "{take} rows, {size} entries");
            }
        }
    }

    #[test]
    fn a_moment_with_more_rows_than_a_read_takes_does_not_stop_the_record() {
        use LogKind::{Command, Fix};
        let record = record([(Command, 7), (Command, 7), (Command, 7), (Fix, 3)]);
        assert_eq!(ids(&walked(&record, 2, 50)), ["000", "001", "003"]);
    }

    #[test]
    fn a_kind_goes_by_one_name() {
        for kind in LogKind::ALL {
            assert_eq!(LogKind::named(kind.name()), Some(kind));
            assert_eq!(json!(kind), json!(kind.name()));
        }
        assert_eq!(LogKind::named("investigation"), None);
    }
}
