//! The page of a project's incidents, or of its alerts: what OneUptime AI did about them
//! (Node's `IncidentAlertAiInsightsReader`).

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_db_pg::ai_run_privacy::{AiRunCondition, AiRunReader};
use ou_db_pg::{DbError, PgRow, ScopePredicate};
use serde_json::json;
use uuid::Uuid;

use super::activity_log::COMMAND_ORIGINS;
use super::reads::{
    any_of, id_in, ids_in, investigation, is_not_set, is_set, once, subject, subject_rows, uuid,
    PageReader, Reads, Rows, FIX_COLUMNS, INVESTIGATION_COLUMNS,
};
use super::{
    build_for_project, window_start, Commands, FixTask, Input, ProjectInput, ProjectInsights,
    Subject,
};
use crate::code_task::reads::CODE_FIX;
use crate::investigation_card::SubjectKind;
use crate::unified_approval::{row_text, row_time};

/// The most of each kind of record of the window that is read, the newest first: commands, the
/// reasons why something was not investigated, and all others.
const MAX_COMMANDS: usize = 5000;
const MAX_REASONS: usize = 2000;
const MAX_ROWS: usize = 1000;

/// The most monitors, and the most services, whose names are read.
const MAX_NAMES: usize = 200;

const FIX_TASK_COLUMNS: [&str; 8] = [
    "_id",
    "status",
    "createdAt",
    "completedAt",
    "taskNumber",
    "codeFixTaskType",
    "triggeredByIncidentId",
    "triggeredByAlertId",
];

const SERVICES_OF_INCIDENTS: &str = r#"SELECT "incidentId", "serviceId" FROM "IncidentService"
 WHERE "incidentId" = ANY($1) ORDER BY "serviceId""#;

const SERVICES_OF_ALERTS: &str = r#"SELECT "alertId", "serviceId" FROM "AlertService"
 WHERE "alertId" = ANY($1) ORDER BY "serviceId""#;

/// The columns by which a kind of record names the incident, and the alert, it is about. One that
/// names both is the incident's.
#[derive(Clone, Copy)]
pub(super) struct About {
    pub(super) incident: &'static str,
    pub(super) alert: &'static str,
}

/// How an investigation, and a pull request, names it.
pub(super) const RUN: About = About {
    incident: "triggeredByIncidentId",
    alert: "triggeredByAlertId",
};

/// How a fix does.
pub(super) const FIX: About = About {
    incident: "incidentId",
    alert: "alertId",
};

impl About {
    /// Those of `rows` that are about an incident, or about an alert.
    pub(super) fn narrow(self, rows: Rows<'_>, kind: SubjectKind) -> Rows<'_> {
        match kind {
            SubjectKind::Incident => rows.with(self.incident, is_set()),
            SubjectKind::Alert => rows
                .with(self.alert, is_set())
                .with(self.incident, is_not_set()),
        }
    }

    pub(super) const fn column(self, kind: SubjectKind) -> &'static str {
        match kind {
            SubjectKind::Incident => self.incident,
            SubjectKind::Alert => self.alert,
        }
    }

    /// The incident, or the alert, that `row` is about.
    pub(super) fn subject(self, kind: SubjectKind, row: &PgRow) -> Option<String> {
        if kind == SubjectKind::Alert && id_in(row, self.incident).is_some() {
            return None;
        }
        id_in(row, self.column(kind))
    }
}

/// The pull requests OneUptime AI was asked for that the reader may see, each as its first turn.
pub(super) fn fix_task_rows(reader: &PageReader, kind: SubjectKind) -> Rows<'static> {
    let may_read = AiRunCondition::Run(AiRunReader::of(&reader.props));
    RUN.narrow(Rows::of("AIRun", &FIX_TASK_COLUMNS), kind)
        .with("runType", json!(CODE_FIX))
        .with("codeTaskId", is_not_set())
        .narrowed_by(ScopePredicate::AiRun(may_read))
}

impl PageReader {
    /// What OneUptime AI did about the project's incidents, or its alerts, in the window before
    /// `now`.
    pub async fn project_insights(
        &self,
        kind: SubjectKind,
        now: DateTime<Utc>,
    ) -> Result<ProjectInsights, DbError> {
        let start = window_start(now);
        let mut reads = Reads::by(self);
        let runs = RUN
            .narrow(Rows::of("AIRun", &INVESTIGATION_COLUMNS), kind)
            .with("runType", json!("Investigation"));
        let mut runs = reads.own(runs.since(start).scan(MAX_ROWS)).await?;
        let tasks = fix_task_rows(self, kind).since(start).scan(MAX_ROWS);
        let mut tasks = reads.own(tasks).await?;
        let fixes = FIX.narrow(Rows::of("AutoRemediationSuggestion", &FIX_COLUMNS), kind);
        let fixes = reads.permitted(fixes.since(start).scan(MAX_ROWS)).await?;
        let are_fixes_hidden = fixes.is_none();
        let mut fixes = fixes.unwrap_or_default();

        let mut named = ids_in(&runs, RUN.column(kind));
        named.extend(ids_in(&tasks, RUN.column(kind)));
        named.extend(ids_in(&fixes, FIX.column(kind)));
        let (subjects, occurrence_ids) = reads.subjects_of(kind, named, start).await?;
        let is_seen = |row: &PgRow, about: About| {
            id_in(row, about.column(kind)).is_some_and(|id| subjects.contains_key(&id))
        };
        runs.retain(|run| is_seen(run, RUN));
        tasks.retain(|task| is_seen(task, RUN));
        fixes.retain(|fix| is_seen(fix, FIX));

        let commands = reads.commands_of(kind, &runs, &fixes, &subjects).await?;
        let not_investigated = reads.not_investigated(kind, start).await?;
        let monitor_names = reads
            .names("Monitor", &subjects, |one| &one.monitor_ids)
            .await?;
        let service_names = reads
            .names("Service", &subjects, |one| &one.service_ids)
            .await?;
        let in_window = reads.count(subject_rows(kind).since(start)).await?;
        let mut activity = Input {
            now,
            occurrence_ids,
            investigations: runs
                .iter()
                .filter_map(|run| investigation(run, id_in(run, RUN.column(kind))))
                .collect(),
            fixes: fixes
                .iter()
                .filter_map(|fix| reads.fix(fix, id_in(fix, FIX.column(kind))))
                .collect(),
            commands,
            preventive_insights: Vec::new(),
            scope: None,
            is_partial: reads.is_partial,
            subjects,
        };
        reads.add_conclusions(&mut activity).await?;
        Ok(build_for_project(ProjectInput {
            kind,
            activity,
            are_fixes_hidden,
            fix_tasks: reads.fix_tasks(kind, &tasks).await?,
            monitor_names,
            service_names,
            subjects_in_window: usize::try_from(in_window).unwrap_or(usize::MAX),
            not_investigated,
        }))
    }
}

impl Reads<'_> {
    /// The incidents, or alerts, of the window and those `named`, of what the reader may see, by
    /// id; and the ids of those of the window.
    async fn subjects_of(
        &mut self,
        kind: SubjectKind,
        named: Vec<String>,
        start: DateTime<Utc>,
    ) -> Result<(HashMap<String, Subject>, Vec<String>), DbError> {
        let in_window = subject_rows(kind).since(start).scan(MAX_ROWS);
        let mut rows = self.readable(in_window).await?;
        let in_window = ids_in(&rows, "_id");
        let known: HashSet<&String> = in_window.iter().collect();
        let mut others: Vec<String> = named.into_iter().filter(|id| !known.contains(id)).collect();
        others.sort_unstable();
        others.dedup();
        if !others.is_empty() {
            let others = subject_rows(kind).with("_id", any_of(&others));
            rows.extend(self.readable(others).await?);
        }
        let mut subjects: HashMap<String, Subject> = rows
            .iter()
            .filter_map(|row| subject(kind, row))
            .map(|one| (one.id.clone(), one))
            .collect();
        self.add_monitors(&mut subjects).await?;
        let sql = match kind {
            SubjectKind::Incident => SERVICES_OF_INCIDENTS,
            SubjectKind::Alert => SERVICES_OF_ALERTS,
        };
        for (id, service) in self.links(sql, &subjects, kind).await? {
            if let Some(subject) = subjects.get_mut(&id) {
                subject.service_ids.push(service);
            }
        }
        Ok((subjects, in_window))
    }

    /// How the commands of these investigations and fixes went.
    async fn commands_of(
        &mut self,
        kind: SubjectKind,
        runs: &[PgRow],
        fixes: &[PgRow],
        subjects: &HashMap<String, Subject>,
    ) -> Result<Commands, DbError> {
        let mut read = Vec::new();
        for (column, rows) in [("aiRunId", runs), ("autoRemediationSuggestionId", fixes)] {
            let ids = ids_in(rows, "_id");
            if ids.is_empty() {
                continue;
            }
            let ran = Rows::of("RunnerJob", &["_id", "status"])
                .with(column, any_of(&ids))
                .with("origin", any_of(&COMMAND_ORIGINS));
            read.push(self.own(ran.scan(MAX_COMMANDS)).await?);
        }
        let jobs = once(read);
        let ended = |status: &str| -> Vec<String> {
            let ended = jobs
                .iter()
                .filter(|job| row_text(job, "status").as_deref() == Some(status));
            ended.filter_map(|job| id_in(job, "_id")).collect()
        };
        let about = |rows: &[PgRow], column: &str| {
            let of_row = |row: &PgRow| Some((id_in(row, "_id")?, id_in(row, column)?));
            rows.iter().filter_map(of_row).collect::<HashMap<_, _>>()
        };
        let of_runs = about(runs, RUN.column(kind));
        let of_fixes = about(fixes, FIX.column(kind));
        let (failed, failed_commands) = self
            .failed_commands(&ended("Failed"), |job| {
                let subject = match id_in(job, "autoRemediationSuggestionId") {
                    Some(fix) => of_fixes.get(&fix),
                    None => of_runs.get(&id_in(job, "aiRunId")?),
                };
                subjects.get(subject?).map(Subject::link)
            })
            .await?;
        Ok(Commands {
            total: i64::try_from(jobs.len()).unwrap_or(i64::MAX),
            failed,
            timed_out: i64::try_from(ended("TimedOut").len()).unwrap_or(i64::MAX),
            failed_commands,
        })
    }

    /// Why OneUptime AI did not investigate those of the window it was kept from, of those the
    /// reader may see.
    async fn not_investigated(
        &mut self,
        kind: SubjectKind,
        start: DateTime<Utc>,
    ) -> Result<HashMap<String, String>, DbError> {
        let decided = Rows::of(kind.table(), &["_id", "aiInvestigationDecision"])
            .with("aiInvestigationDecision", is_set())
            .since(start)
            .scan(MAX_REASONS);
        let decided = self.own(decided).await?;
        let reason = |row: &PgRow| {
            let code = row.get("aiInvestigationDecision")?.get("code")?;
            Some((id_in(row, "_id")?, code.as_str()?.to_string()))
        };
        let mut reasons: HashMap<String, String> = decided.iter().filter_map(reason).collect();
        if reasons.is_empty() {
            return Ok(reasons);
        }
        let ids: Vec<&String> = reasons.keys().collect();
        let readable = Rows::of(kind.table(), &["_id"]).with("_id", any_of(&ids));
        let readable = ids_in(&self.readable(readable).await?, "_id");
        let readable: HashSet<String> = readable.into_iter().collect();
        reasons.retain(|id, _| readable.contains(id));
        Ok(reasons)
    }

    /// The names of the monitors, or services, that most of these incidents or alerts have, by id:
    /// of those the reader may see.
    async fn names(
        &mut self,
        table: &'static str,
        subjects: &HashMap<String, Subject>,
        ids_of: impl Fn(&Subject) -> &[String],
    ) -> Result<HashMap<String, String>, DbError> {
        let mut counts: HashMap<&String, usize> = HashMap::new();
        for subject in subjects.values() {
            let ids: HashSet<&String> = ids_of(subject).iter().collect();
            for id in ids {
                *counts.entry(id).or_default() += 1;
            }
        }
        let mut ids: Vec<(Reverse<usize>, &String)> = counts
            .into_iter()
            .map(|(id, count)| (Reverse(count), id))
            .collect();
        ids.sort_unstable();
        ids.truncate(MAX_NAMES);
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let ids: Vec<&String> = ids.into_iter().map(|(_, id)| id).collect();
        let named = Rows::of(table, &["_id", "name"]).with("_id", any_of(&ids));
        let rows = self.readable(named).await?;
        let named = |row: &PgRow| Some((id_in(row, "_id")?, row_text(row, "name")?));
        Ok(rows.iter().filter_map(named).collect())
    }

    /// The pull requests, each as far as its newest turn got.
    async fn fix_tasks(&self, kind: SubjectKind, tasks: &[PgRow]) -> Result<Vec<FixTask>, DbError> {
        let ids: Vec<Uuid> = tasks
            .iter()
            .filter_map(|task| uuid(&id_in(task, "_id")?))
            .collect();
        let replies = self.code_runs().replies_read(&ids).await?;
        let task = |task: &PgRow| {
            let newest =
                uuid(&id_in(task, "_id")?).and_then(|id| replies.get(&id)?.newest.as_ref());
            Some(FixTask {
                status: match newest {
                    Some(turn) => turn.status.clone(),
                    None => row_text(task, "status"),
                },
                created_at: row_time(task, "createdAt")?,
                subject_id: id_in(task, RUN.column(kind))?,
            })
        };
        Ok(tasks.iter().filter_map(task).collect())
    }
}
