//! One fix at a time of the same problem (Node's `CodeFixOnItsWay`, #9882).
//!
//! A fix OneUptime AI starts - of an exception, an incident, an alert, an AI insight, a trace's
//! performance, a service's logging or tracing, or its telemetry leaks - is a Code task. Its
//! first turn, and the fix asked again, carry what it is a fix of; a reply someone sends in Code
//! only names its task. The fix is on its way while any turn of its task is queued or running.
//!
//! A fix's run is written only while no other fix of the same problem is on its way. That is
//! decided under the project's lock (`ProjectLimitLock`), held until the run is written
//! ([`FixesOnTheirWay`]): of two asked at once the second waits for the first's run, and sees it.
//! A reply, a request typed in Code, a chat or an investigation is a fix of nothing, and is held
//! to nothing here.

use ou_db_pg::{relation_id, DbError, PgRow};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool, Postgres, Transaction};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use uuid::Uuid;

/// What a fix asked again is told while another of the same problem is on its way
/// (`CODE_TASK_TRY_AGAIN_FIX_ON_ITS_WAY_MESSAGE`).
pub const ANOTHER_FIX_ON_ITS_WAY_MESSAGE: &str = "OneUptime AI is already working on another fix for the same problem. Wait for it to finish, then try again if you still need to.";

/// How long a fix waits for the others being written in its project, which takes each a moment.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// How long it waits before it asks again whether they are.
const BETWEEN_TRIES: Duration = Duration::from_millis(50);

/// The recipe of a run that names none (`CodeFixTaskTypeHelper.fromDatabaseValue`).
const FIX_EXCEPTION: &str = "FixException";

/// The recipes of an AI insight's fixes, every lane's (`getTelemetryAiFixTaskTypes`).
const INSIGHT_RECIPES: [&str; 3] = ["CodeRequest", FIX_EXCEPTION, "ImproveExceptionHandling"];

/// What a fix is of (`CodeFixProblemKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProblemKind {
    /// An exception.
    Exception,
    /// An incident.
    Incident,
    /// An alert.
    Alert,
    /// An AI insight.
    Insight,
    /// A trace, by its performance.
    Trace,
    /// A service, by its logging or its tracing.
    Service,
    /// A service's sensitive data in its telemetry, fixed in one repository.
    TelemetryLeaks,
}

impl ProblemKind {
    /// The column a fix carries its record in; none for one its context names
    /// (`getRecordColumn`).
    fn column(self) -> Option<&'static str> {
        match self {
            Self::Exception => Some("triggeredByTelemetryExceptionId"),
            Self::Incident => Some("triggeredByIncidentId"),
            Self::Alert => Some("triggeredByAlertId"),
            Self::Insight => Some("triggeredByAiInsightId"),
            Self::Trace | Self::Service | Self::TelemetryLeaks => None,
        }
    }
}

/// A problem one fix at a time is held to (`CodeFixProblem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// What it is.
    pub kind: ProblemKind,
    /// The record's id, the trace's or the service's.
    pub record: String,
    /// The recipes a fix of it is.
    pub recipes: Vec<String>,
    /// The repository a service's telemetry is fixed in.
    pub repository: Option<String>,
}

impl Problem {
    fn new(kind: ProblemKind, record: String, recipes: &[&str]) -> Self {
        Self {
            kind,
            record,
            recipes: recipes.iter().map(ToString::to_string).collect(),
            repository: None,
        }
    }

    /// What a second fix of the problem is told: what OneUptime AI is already doing, and where to
    /// follow it (`getRefusal`).
    fn refusal(&self) -> String {
        let recipe = self.recipes.first().map_or("", String::as_str);
        match (self.kind, recipe) {
            (ProblemKind::Exception, "WriteRegressionTest") => "OneUptime AI is already writing a regression test for this exception. Follow it in Code.".to_string(),
            (ProblemKind::Exception, "ImproveExceptionHandling") => "OneUptime AI is already improving how this exception is handled. Follow it in Code.".to_string(),
            (ProblemKind::Exception, _) => "OneUptime AI is already fixing this exception. Follow it in Code.".to_string(),
            (ProblemKind::Incident | ProblemKind::Alert, recipe) => {
                let record = if self.kind == ProblemKind::Incident { "incident" } else { "alert" };
                if recipe == "ImproveInstrumentation" {
                    format!("OneUptime AI is already improving the instrumentation this {record} needs. Follow it in Code.")
                } else {
                    format!("OneUptime AI is already writing a fix pull request for this {record}. Follow it in Code.")
                }
            }
            (ProblemKind::Insight, _) => "OneUptime AI is already working on this finding. Follow it in Code.".to_string(),
            (ProblemKind::Trace, _) => "OneUptime AI is already writing a performance fix for this trace. Follow it in Code.".to_string(),
            (ProblemKind::Service, "ImproveTracing") => "OneUptime AI is already improving this service's tracing. Follow it in Code.".to_string(),
            (ProblemKind::Service, _) => "OneUptime AI is already improving this service's logging. Follow it in Code.".to_string(),
            (ProblemKind::TelemetryLeaks, _) => "OneUptime AI is already stopping this service writing sensitive data to its telemetry in this repository. Follow it in Code.".to_string(),
        }
    }

    /// Whether the run under `alias` is a fix of the problem (`getIsFixOfSql`): of one of its
    /// recipes (`$2`), carrying its record (`$3`) and, for a service's telemetry, in its
    /// repository (`$4`).
    fn is_fixed_by(&self, alias: &str) -> String {
        let legacy = if self.recipes.iter().any(|recipe| recipe == FIX_EXCEPTION) {
            format!(r#" OR {alias}."codeFixTaskType" IS NULL"#)
        } else {
            String::new()
        };
        let recipe = format!(r#"({alias}."codeFixTaskType" = ANY($2::text[]){legacy})"#);
        let record = match self.kind.column() {
            Some(column) => format!(r#"{alias}."{column}" = $3::uuid"#),
            None => format!(r#"{alias}."taskContext" @> $3::jsonb"#),
        };
        format!(
            r#"({record} AND {recipe} AND ($4::uuid IS NULL OR {alias}."codeRepositoryId" = $4::uuid))"#
        )
    }

    /// What `$3` of [`Problem::is_fixed_by`] is: the record's id, or the context that names it.
    fn record_sent(&self) -> String {
        match self.kind {
            ProblemKind::Trace => json!({ "traceId": self.record }).to_string(),
            ProblemKind::Service => json!({ "telemetryServiceId": self.record }).to_string(),
            ProblemKind::TelemetryLeaks => {
                json!({ "telemetryLeakFix": { "serviceId": self.record } }).to_string()
            }
            _ => self.record.clone(),
        }
    }
}

/// The problems `run` is a fix of, read off what it carries: its record and its recipe
/// (`problemsOf`). None for a run that is a fix of nothing.
pub fn problems_of(run: &PgRow) -> Vec<Problem> {
    let text = |column: &str| run.get(column).and_then(Value::as_str).unwrap_or_default();
    let id = |column: &str| {
        run.get(column)
            .and_then(relation_id::read)
            .and_then(|id| Uuid::parse_str(id.trim()).ok())
            .map(|id| id.to_string())
    };
    let context = run.get("taskContext").unwrap_or(&Value::Null);
    let named = |name: &str| {
        context[name]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    };
    if text("runType") != "CodeFix" {
        return Vec::new();
    }
    let recipe = Some(text("codeFixTaskType"))
        .filter(|recipe| !recipe.is_empty())
        .unwrap_or(FIX_EXCEPTION);
    let mut problems = Vec::new();
    match recipe {
        FIX_EXCEPTION | "WriteRegressionTest" | "ImproveExceptionHandling" => {
            let exception = id("triggeredByTelemetryExceptionId");
            problems
                .extend(exception.map(|id| Problem::new(ProblemKind::Exception, id, &[recipe])));
        }
        "ImproveInstrumentation" | "FixFromIncident" => {
            // Of exactly one of the two.
            match (id("triggeredByIncidentId"), id("triggeredByAlertId")) {
                (Some(id), None) => {
                    problems.push(Problem::new(ProblemKind::Incident, id, &[recipe]));
                }
                (None, Some(id)) => problems.push(Problem::new(ProblemKind::Alert, id, &[recipe])),
                _ => {}
            }
        }
        "FixPerformance" => problems.extend(
            named("traceId").map(|trace| Problem::new(ProblemKind::Trace, trace, &[recipe])),
        ),
        "ImproveLogging" | "ImproveTracing" => problems.extend(
            named("telemetryServiceId")
                .map(|service| Problem::new(ProblemKind::Service, service, &[recipe])),
        ),
        "FixSensitiveDataInTelemetry" => {
            let service = context["telemetryLeakFix"]["serviceId"]
                .as_str()
                .and_then(|id| Uuid::parse_str(id).ok());
            if let (Some(service), Some(repository)) = (service, id("codeRepositoryId")) {
                problems.push(Problem {
                    repository: Some(repository),
                    ..Problem::new(ProblemKind::TelemetryLeaks, service.to_string(), &[recipe])
                });
            }
        }
        _ => {}
    }
    if let Some(insight) = id("triggeredByAiInsightId") {
        if INSIGHT_RECIPES.contains(&recipe) {
            problems.push(Problem::new(
                ProblemKind::Insight,
                insight,
                &INSIGHT_RECIPES,
            ));
        } else if recipe == "FixRumUx" {
            problems.push(Problem::new(ProblemKind::Insight, insight, &[recipe]));
        }
    }
    problems
}

/// A project's fixes while one more is decided: no other is written until this is let go of, once
/// the run is.
pub struct FixesOnTheirWay {
    project: Uuid,
    /// Holds the project's lock; behind a lock of its own, as hooks hand it on by reference.
    held: Mutex<Transaction<'static, Postgres>>,
}

/// The project it holds: the transaction behind the lock says nothing more.
impl std::fmt::Debug for FixesOnTheirWay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixesOnTheirWay")
            .field("project", &self.project)
            .finish_non_exhaustive()
    }
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

impl FixesOnTheirWay {
    /// Waits for the fixes being written in `project`, and keeps others waiting. It waits without
    /// a database connection, which the fix being written needs to be.
    pub async fn hold(pool: &PgPool, project: Uuid) -> Result<Self, DbError> {
        let give_up = Instant::now() + LONGEST_WAIT;
        loop {
            let mut held = pool.begin().await.map_err(failed)?;
            let is_held: bool =
                sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
                    .bind(format!("project-limit:code-fix-on-its-way:{project}"))
                    .fetch_one(&mut *held)
                    .await
                    .map_err(failed)?;
            if is_held {
                return Ok(Self {
                    project,
                    held: Mutex::new(held),
                });
            }
            held.rollback().await.map_err(failed)?;
            if Instant::now() >= give_up {
                return Err(DbError::Database(
                    "Another fix of this project was still being written.".to_string(),
                ));
            }
            tokio::time::sleep(BETWEEN_TRIES).await;
        }
    }

    /// Refuses a fix of `problem` while one is on its way: a turn queued or running that is one
    /// itself, or whose task's first turn is, as a reply someone sent in Code
    /// (`getTurnStatement`). One asked again (`is_asked_again`) is told so in its own words.
    pub async fn refuse_second_of(
        &self,
        problem: &Problem,
        is_asked_again: bool,
    ) -> Result<(), DbError> {
        let sql = format!(
            r#"SELECT EXISTS (
                SELECT 1 FROM "AIRun" AS turn
                LEFT JOIN "AIRun" AS task ON task."_id" = turn."codeTaskId"
                    AND task."projectId" = $1 AND task."runType" = 'CodeFix'
                    AND task."codeTaskId" IS NULL AND task."deletedAt" IS NULL
                WHERE turn."projectId" = $1 AND turn."runType" = 'CodeFix'
                    AND turn."deletedAt" IS NULL
                    AND turn."status" NOT IN ('Completed', 'NoFixFound', 'Error', 'Cancelled', 'Stale')
                    AND ({} OR {})
            )"#,
            problem.is_fixed_by("turn"),
            problem.is_fixed_by("task")
        );
        let mut held = self.held.lock().await;
        let is_on_its_way: bool = sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(self.project)
            .bind(&problem.recipes)
            .bind(problem.record_sent())
            .bind(&problem.repository)
            .fetch_one(&mut **held)
            .await
            .map_err(failed)?;
        match (is_on_its_way, is_asked_again) {
            (false, _) => Ok(()),
            (true, true) => Err(DbError::BadData(ANOTHER_FIX_ON_ITS_WAY_MESSAGE.to_string())),
            (true, false) => Err(DbError::BadData(problem.refusal())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECORD: &str = "3a000000-0000-4000-8000-000000000001";
    const OTHER: &str = "3a000000-0000-4000-8000-000000000002";

    fn problems(run: Value) -> Vec<Problem> {
        problems_of(&run.as_object().cloned().unwrap_or_default())
    }

    fn of(kind: ProblemKind, record: &str, recipes: &[&str]) -> Vec<Problem> {
        vec![Problem::new(kind, record.to_string(), recipes)]
    }

    #[test]
    fn a_fix_is_of_what_its_run_carries() {
        // No recipe is an exception's fix, as the runs of before recipes were.
        for recipe in [Value::Null, json!("FixException")] {
            assert_eq!(
                problems(json!({
                    "runType": "CodeFix", "codeFixTaskType": recipe,
                    "triggeredByTelemetryExceptionId": RECORD,
                })),
                of(ProblemKind::Exception, RECORD, &["FixException"])
            );
        }
        for (column, kind) in [
            ("triggeredByIncidentId", ProblemKind::Incident),
            ("triggeredByAlertId", ProblemKind::Alert),
        ] {
            assert_eq!(
                problems(
                    json!({ "runType": "CodeFix", "codeFixTaskType": "FixFromIncident", column: RECORD })
                ),
                of(kind, RECORD, &["FixFromIncident"])
            );
        }
        assert_eq!(
            problems(json!({
                "runType": "CodeFix", "codeFixTaskType": "FixPerformance",
                "taskContext": { "traceId": "4bf92f35" },
            })),
            of(ProblemKind::Trace, "4bf92f35", &["FixPerformance"])
        );
        assert_eq!(
            problems(json!({
                "runType": "CodeFix", "codeFixTaskType": "ImproveTracing",
                "taskContext": { "telemetryServiceId": RECORD },
            })),
            of(ProblemKind::Service, RECORD, &["ImproveTracing"])
        );
        assert_eq!(
            problems(json!({
                "runType": "CodeFix", "codeFixTaskType": "FixSensitiveDataInTelemetry",
                "codeRepositoryId": OTHER,
                "taskContext": { "telemetryLeakFix": { "serviceId": RECORD.to_uppercase() } },
            })),
            vec![Problem {
                repository: Some(OTHER.to_string()),
                ..Problem::new(
                    ProblemKind::TelemetryLeaks,
                    RECORD.to_string(),
                    &["FixSensitiveDataInTelemetry"]
                )
            }]
        );
        assert_eq!(
            problems(json!({
                "runType": "CodeFix", "codeFixTaskType": "FixRumUx", "triggeredByAiInsightId": RECORD,
            })),
            of(ProblemKind::Insight, RECORD, &["FixRumUx"])
        );
        // The fix of an exception OneUptime opened for an insight is a fix of both.
        assert_eq!(
            problems(json!({
                "runType": "CodeFix", "triggeredByTelemetryExceptionId": RECORD,
                "triggeredByAiInsightId": OTHER,
            }))
            .iter()
            .map(|problem| (problem.kind, problem.record.as_str()))
            .collect::<Vec<_>>(),
            [
                (ProblemKind::Exception, RECORD),
                (ProblemKind::Insight, OTHER)
            ]
        );
    }

    #[test]
    fn a_run_that_names_no_problem_is_a_fix_of_nothing() {
        for run in [
            json!({ "runType": "Investigation", "triggeredByIncidentId": RECORD }),
            json!({ "runType": "CodeFix", "codeTaskId": RECORD }),
            json!({ "runType": "CodeFix", "codeFixTaskType": "CodeRequest" }),
            json!({ "runType": "CodeFix", "codeFixTaskType": "GitHubIssueFix", "triggeredByIncidentId": RECORD }),
            json!({ "runType": "CodeFix", "codeFixTaskType": "FixPerformance", "taskContext": { "traceId": "" } }),
            json!({ "runType": "CodeFix", "codeFixTaskType": "FixFromIncident", "triggeredByIncidentId": RECORD, "triggeredByAlertId": OTHER }),
            json!({ "runType": "CodeFix", "codeFixTaskType": "FixSensitiveDataInTelemetry", "taskContext": { "telemetryLeakFix": { "serviceId": RECORD } } }),
        ] {
            assert_eq!(problems(run.clone()), Vec::new(), "{run}");
        }
    }

    #[test]
    fn a_second_fix_is_told_what_is_already_being_done() {
        let told = |kind, recipe| Problem::new(kind, RECORD.to_string(), &[recipe]).refusal();
        for (kind, recipe, words) in [
            (ProblemKind::Exception, "FixException", "already fixing this exception"),
            (ProblemKind::Exception, "WriteRegressionTest", "already writing a regression test for this exception"),
            (ProblemKind::Exception, "ImproveExceptionHandling", "already improving how this exception is handled"),
            (ProblemKind::Incident, "FixFromIncident", "already writing a fix pull request for this incident"),
            (ProblemKind::Alert, "ImproveInstrumentation", "already improving the instrumentation this alert needs"),
            (ProblemKind::Insight, "CodeRequest", "already working on this finding"),
            (ProblemKind::Trace, "FixPerformance", "already writing a performance fix for this trace"),
            (ProblemKind::Service, "ImproveLogging", "already improving this service's logging"),
            (ProblemKind::Service, "ImproveTracing", "already improving this service's tracing"),
            (ProblemKind::TelemetryLeaks, "FixSensitiveDataInTelemetry", "already stopping this service writing sensitive data to its telemetry in this repository"),
        ] {
            assert_eq!(
                told(kind, recipe),
                format!("OneUptime AI is {words}. Follow it in Code.")
            );
        }
    }
}
