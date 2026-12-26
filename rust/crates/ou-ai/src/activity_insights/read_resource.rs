//! The pages of a cluster, or of another resource: what OneUptime AI did there, as insights
//! (Node's `AiActivityInsightsReader`) and as a list of its investigations.

use std::cmp::Reverse;
use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, PgRow};
use serde_json::{json, Value};
use uuid::Uuid;

use super::reads::{
    any_of, failed, id_in, ids_in, investigation, lacks_summary, once, subject, subject_rows, uuid,
    PageReader, Reads, Rows, FIX_COLUMNS, INVESTIGATION_COLUMNS,
};
use super::{
    build, window_start, ActivityInsights, Commands, Input, Investigation, PreventiveInsight,
    Scope, Subject,
};
use crate::investigation_card::SubjectKind;
use crate::unified_approval::{row_text, row_time};

/// The most commands of the window that are read, and the most of anything else.
const MAX_COMMANDS: usize = 2000;
const MAX_ROWS: usize = 500;

/// The most incidents, and the most alerts, whose investigations a list looks for, and the most
/// investigations of each that it reads.
const MAX_LISTED_SUBJECTS: usize = 200;
const MAX_LISTED_RUNS: usize = 100;

/// The most findings that are read. The page lists fewer.
const MAX_FINDINGS: i64 = 200;

/// Where a finding stands that nobody has dealt with yet (`AIInsightStatus`).
const OPEN: [&str; 3] = ["Detected", "ActionRequired", "FixOpened"];

/// The newest open findings about one resource: those whose fingerprint has its id between two
/// colons, and those about an exception of its own.
const OPEN_FINDINGS: &str = r#"SELECT finding."_id" FROM "AIInsight" finding
 WHERE finding."projectId" = $1 AND finding.status = ANY($2) AND finding."deletedAt" IS NULL
   AND ($3::text = ANY(string_to_array(lower(finding.fingerprint), ':'))
        OR EXISTS (SELECT 1 FROM "TelemetryException" raised
                    WHERE raised."_id" = finding."telemetryExceptionId"
                      AND raised."primaryEntityId" = $4))
 ORDER BY finding."lastSeenAt" DESC LIMIT $5"#;

const COMMAND_COLUMNS: [&str; 6] = [
    "_id",
    "stepId",
    "status",
    "createdAt",
    "aiRunId",
    "autoRemediationSuggestionId",
];

const FINDING_COLUMNS: [&str; 7] = [
    "_id",
    "title",
    "insightType",
    "severity",
    "status",
    "lastSeenAt",
    "occurrenceCount",
];

/// A cluster, a host or another resource that has a page about OneUptime AI.
#[derive(Debug, Clone)]
pub struct Resource {
    /// Its id.
    pub id: Uuid,
    /// The table it is kept in.
    pub table: &'static str,
    /// The column by which a command and a fix name it.
    pub column: &'static str,
    /// The relation by which an incident and an alert do: a cloud account has none.
    pub relation: Option<&'static str>,
    /// The labels of a series that say its id or its name.
    pub label_keys: Vec<&'static str>,
}

/// An investigation as a list shows it.
#[derive(Debug, Clone)]
pub struct ListedInvestigation {
    /// The investigation.
    pub run: Investigation,
    /// The incident it is about.
    pub incident: Option<Subject>,
    /// The alert it is about.
    pub alert: Option<Subject>,
}

/// Whether a command only asks whether OneUptime AI can reach its cluster or resource.
pub fn is_connection_test(step_id: Option<&str>) -> bool {
    let names = ["ai-access-test-", "resource-ai-access-test-"];
    step_id.is_some_and(|step| names.iter().any(|name| step.starts_with(name)))
}

impl PageReader {
    /// What OneUptime AI did on a resource in the window before `now`.
    pub async fn resource_insights(
        &self,
        resource: &Resource,
        now: DateTime<Utc>,
    ) -> Result<ActivityInsights, DbError> {
        let start = window_start(now);
        let mut reads = Reads::by(self);
        let jobs = reads.commands_on(resource, start).await?;
        let linked = reads.linked_to(resource, Some(start), MAX_ROWS).await?;
        let ran = ids_in(&jobs, "aiRunId");
        let runs = reads
            .investigations_of(ran, &linked, Some(start), MAX_ROWS)
            .await?;
        let fixes = reads.fixes_of(resource, &jobs, start).await?;

        let occurrence_ids = linked.iter().flatten().map(|one| one.id.clone()).collect();
        let mut subjects = by_id(linked);
        reads.add_subjects_of(&runs, &mut subjects).await?;
        reads.add_monitors(&mut subjects).await?;

        let commands = reads.outcomes(&jobs, &runs, &fixes, &subjects).await?;
        let investigations = runs.iter().filter_map(|run| {
            let mut run = investigation(run, subject_of_run(run))?;
            if run.subject_id.is_none() {
                run.tldr = None;
                run.human_verdict = None;
                run.auto_grade = None;
            }
            Some(run)
        });
        let mut input = Input {
            now,
            occurrence_ids,
            investigations: investigations.collect(),
            fixes: fixes
                .iter()
                .filter_map(|fix| reads.fix(fix, subject_of_fix(fix)))
                .collect(),
            commands,
            preventive_insights: reads.open_findings(resource).await?,
            scope: Some(reads.scope(resource).await?),
            is_partial: reads.is_partial,
            subjects,
        };
        reads.add_conclusions(&mut input).await?;
        Ok(build(&input))
    }

    /// The newest `limit` investigations of a resource: those that ran a command on it, `ran`, and
    /// those about its incidents and alerts, none about one the reader may not see. A completed one
    /// without a short summary has the summary its report opens with.
    pub async fn resource_investigations(
        &self,
        resource: &Resource,
        ran: &[Uuid],
        limit: usize,
    ) -> Result<Vec<ListedInvestigation>, DbError> {
        let mut reads = Reads::by(self);
        let linked = reads.linked_to(resource, None, MAX_LISTED_SUBJECTS).await?;
        let ran = ran.iter().map(Uuid::to_string).collect();
        let runs = reads
            .investigations_of(ran, &linked, None, MAX_LISTED_RUNS)
            .await?;
        let mut subjects = by_id(linked);
        reads.add_subjects_of(&runs, &mut subjects).await?;
        let seen = |run: &PgRow, column: &str| match id_in(run, column) {
            Some(id) => subjects.get(&id).cloned().map(Some),
            None => Some(None),
        };
        let listed = runs.iter().filter_map(|run| {
            Some(ListedInvestigation {
                incident: seen(run, "triggeredByIncidentId")?,
                alert: seen(run, "triggeredByAlertId")?,
                run: investigation(run, subject_of_run(run))?,
            })
        });
        let mut listed: Vec<ListedInvestigation> = listed.collect();
        listed.sort_by_key(|one| Reverse(one.run.created_at));
        listed.truncate(limit);

        let without = listed.iter().filter(|one| lacks_summary(&one.run));
        let without: Vec<Uuid> = without.filter_map(|one| uuid(&one.run.ai_run_id)).collect();
        let mut conclusions = reads.conclusions(&without).await?;
        for ListedInvestigation { run, .. } in &mut listed {
            let conclusion = uuid(&run.ai_run_id).and_then(|id| conclusions.remove(&id));
            run.report_summary = conclusion.and_then(|conclusion| conclusion.summary);
        }
        Ok(listed)
    }
}

fn by_id(subjects: [Vec<Subject>; 2]) -> HashMap<String, Subject> {
    let subjects = subjects.into_iter().flatten();
    subjects.map(|one| (one.id.clone(), one)).collect()
}

/// The incident or alert an investigation is about.
fn subject_of_run(run: &PgRow) -> Option<String> {
    id_in(run, "triggeredByIncidentId").or_else(|| id_in(run, "triggeredByAlertId"))
}

/// The incident or alert a fix is for.
fn subject_of_fix(fix: &PgRow) -> Option<String> {
    id_in(fix, "incidentId").or_else(|| id_in(fix, "alertId"))
}

impl Reads<'_> {
    /// The commands OneUptime AI ran on the resource.
    async fn commands_on(
        &mut self,
        resource: &Resource,
        start: DateTime<Utc>,
    ) -> Result<Vec<PgRow>, DbError> {
        let ran = Rows::of("RunnerJob", &COMMAND_COLUMNS)
            .with(resource.column, json!(resource.id))
            .since(start)
            .scan(MAX_COMMANDS);
        let mut jobs = self.own(ran).await?;
        jobs.retain(|job| !is_connection_test(row_text(job, "stepId").as_deref()));
        Ok(jobs)
    }

    /// The newest incidents and the newest alerts of the resource that the reader may see, `limit`
    /// of each at most.
    async fn linked_to(
        &mut self,
        resource: &Resource,
        start: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<[Vec<Subject>; 2], DbError> {
        let mut found = [Vec::new(), Vec::new()];
        let Some(relation) = resource.relation else {
            return Ok(found);
        };
        let kinds = [SubjectKind::Incident, SubjectKind::Alert];
        for (kind, found) in kinds.into_iter().zip(&mut found) {
            let mut linked = subject_rows(kind).with(relation, any_of(&[resource.id]));
            if let Some(start) = start {
                linked = linked.since(start);
            }
            let rows = self.readable(linked.scan(limit)).await?;
            found.extend(rows.iter().filter_map(|row| subject(kind, row)));
        }
        Ok(found)
    }

    /// The investigations of the runs `ran`, and those about the resource's incidents and alerts,
    /// the newest `limit` of each at most.
    async fn investigations_of(
        &mut self,
        ran: Vec<String>,
        [incidents, alerts]: &[Vec<Subject>; 2],
        start: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<PgRow>, DbError> {
        let ids = |subjects: &[Subject]| subjects.iter().map(|one| one.id.clone()).collect();
        let about: [(&str, Vec<String>); 3] = [
            ("_id", ran),
            ("triggeredByIncidentId", ids(incidents)),
            ("triggeredByAlertId", ids(alerts)),
        ];
        let mut read = Vec::new();
        for (column, ids) in about {
            if ids.is_empty() {
                continue;
            }
            let mut runs = Rows::of("AIRun", &INVESTIGATION_COLUMNS)
                .with("runType", json!("Investigation"))
                .with(column, any_of(&ids));
            if let Some(start) = start {
                runs = runs.since(start);
            }
            read.push(self.own(runs.scan(limit)).await?);
        }
        Ok(once(read))
    }

    /// The fixes for the resource, and those that ran one of the commands.
    async fn fixes_of(
        &mut self,
        resource: &Resource,
        jobs: &[PgRow],
        start: DateTime<Utc>,
    ) -> Result<Vec<PgRow>, DbError> {
        let ran = ids_in(jobs, "autoRemediationSuggestionId");
        let mut asked = vec![(resource.column, json!(resource.id))];
        if !ran.is_empty() {
            asked.push(("_id", any_of(&ran)));
        }
        let mut read = Vec::new();
        for (column, value) in asked {
            let fixes = Rows::of("AutoRemediationSuggestion", &FIX_COLUMNS)
                .with(column, value)
                .since(start)
                .scan(MAX_ROWS);
            read.push(self.own(fixes).await?);
        }
        Ok(once(read))
    }

    /// Adds the incidents and alerts the investigations are about, where the reader may see them.
    async fn add_subjects_of(
        &mut self,
        runs: &[PgRow],
        subjects: &mut HashMap<String, Subject>,
    ) -> Result<(), DbError> {
        for (kind, column) in [
            (SubjectKind::Incident, "triggeredByIncidentId"),
            (SubjectKind::Alert, "triggeredByAlertId"),
        ] {
            let mut ids = ids_in(runs, column);
            ids.retain(|id| !subjects.contains_key(id));
            if ids.is_empty() {
                continue;
            }
            let rows = self
                .readable(subject_rows(kind).with("_id", any_of(&ids)))
                .await?;
            let found = rows.iter().filter_map(|row| subject(kind, row));
            subjects.extend(found.map(|one| (one.id.clone(), one)));
        }
        Ok(())
    }

    /// How the commands went, and what they were run for.
    async fn outcomes(
        &mut self,
        jobs: &[PgRow],
        runs: &[PgRow],
        fixes: &[PgRow],
        subjects: &HashMap<String, Subject>,
    ) -> Result<Commands, DbError> {
        let about = |rows: &[PgRow], subject_of: fn(&PgRow) -> Option<String>| {
            let of_row = |row: &PgRow| Some((id_in(row, "_id")?, subject_of(row)));
            rows.iter().filter_map(of_row).collect::<HashMap<_, _>>()
        };
        let of_runs = about(runs, subject_of_run);
        let of_fixes = about(fixes, subject_of_fix);
        let ended = |status: &'static str| {
            jobs.iter()
                .filter(move |job| row_text(job, "status").as_deref() == Some(status))
        };
        let ids: Vec<String> = ended("Failed")
            .filter_map(|job| id_in(job, "_id"))
            .collect();
        let (failed, failed_commands) = self
            .failed_commands(&ids, |job| {
                let named = |column| id_in(job, column);
                let fix = named("autoRemediationSuggestionId").and_then(|id| of_fixes.get(&id));
                let run = || of_runs.get(&named("aiRunId")?);
                let subject = fix.or_else(run)?.as_ref()?;
                subjects.get(subject).map(Subject::link)
            })
            .await?;
        Ok(Commands {
            total: i64::try_from(jobs.len()).unwrap_or(i64::MAX),
            failed,
            timed_out: i64::try_from(ended("TimedOut").count()).unwrap_or(i64::MAX),
            failed_commands,
        })
    }

    /// What OneUptime AI found wrong with the resource before anybody was paged for it, of what
    /// the reader may see.
    async fn open_findings(
        &mut self,
        resource: &Resource,
    ) -> Result<Vec<PreventiveInsight>, DbError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(OPEN_FINDINGS)
            .bind(self.by.project_id)
            .bind(&OPEN[..])
            .bind(resource.id.to_string())
            .bind(resource.id)
            .bind(MAX_FINDINGS)
            .fetch_all(&self.by.pool)
            .await
            .map_err(failed)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let findings = Rows::of("AIInsight", &FINDING_COLUMNS).with("_id", any_of(&ids));
        let rows = self.readable(findings).await?;
        let finding = |row: &PgRow| {
            let text = |column| row_text(row, column).unwrap_or_default();
            Some(PreventiveInsight {
                id: id_in(row, "_id")?,
                title: text("title"),
                insight_type: text("insightType"),
                severity: text("severity"),
                status: text("status"),
                last_seen_at: row_time(row, "lastSeenAt"),
                occurrence_count: row.get("occurrenceCount").and_then(Value::as_i64),
            })
        };
        Ok(rows.iter().filter_map(finding).collect())
    }

    /// What names the resource itself, which is no part of it.
    async fn scope(&mut self, resource: &Resource) -> Result<Scope, DbError> {
        let named = Rows::of(resource.table, &["name"]).with("_id", json!(resource.id));
        let rows = self.own(named).await?;
        Ok(Scope {
            label_keys: resource.label_keys.clone(),
            names: rows
                .iter()
                .filter_map(|row| row_text(row, "name"))
                .collect(),
        })
    }
}
