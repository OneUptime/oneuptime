//! ONE FIX AT A TIME OF THE SAME PROBLEM (Node's `CodeFixOnItsWay`).
//!
//! A fix OneUptime starts - Fix with AI on an exception, an investigation's fix pull request,
//! a trace's performance fix, a service's logging or tracing, an AI insight's fix - is a Code
//! task. Its first turn carries what it is a fix of: the record and the recipe. Its later
//! turns are either the fix asked again, which carries the same, or a reply someone sent in
//! Code, which only names its task. The task is on its way while any of its turns is queued or
//! running.
//!
//! So a second fix of the same problem is refused while a turn that is queued or running is
//! of a task that is a fix of it: the turn carries the problem itself, or its task's first
//! turn does. One statement, with no limit on how many tasks the problem had, read in the
//! transaction that writes the second fix and under the project's lock
//! ([`lock_project`]) - of two asked at the same moment, the second sees the first.
//!
//! A fix's run written through the API is held to the same (`getCreateLimit`, the hooks of
//! `AIRun`): [`FixesOnTheirWay`] takes the same lock without holding a database connection while
//! it waits, keeps it until the run is written, and refuses the run in Node's words
//! ([`Problem::refusal`]) while another fix of its problem is on its way.
//!
//! A slow function of a profile, which a Code request names only in its context, is held to it
//! only when the Profiler's "Fix with AI" starts the request ([`Problem::of_profile_function`]):
//! a request typed in Code may name the same function without being its fix, so it is never read
//! off the run itself ([`RunFacts::problems`]).

use super::exception_fix::on_its_way_message;
use crate::code_task::CODE_TASK_TRY_AGAIN_FIX_ON_ITS_WAY_MESSAGE;
use ou_code_host::task_type::{CodeFixContextKind, CodeFixTaskType};
use ou_db_pg::{relation_id, DbError, PgRow};
use ou_runtime::job_places::WaitsOutside;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use uuid::Uuid;

/// How long a run written through the API waits for the other fixes being written in its
/// project, which take each a moment.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// How long it waits before it asks again whether they are.
const BETWEEN_TRIES: Duration = Duration::from_millis(50);

/// The recipes an AI insight's fix is of, whichever lane found it
/// (`getTelemetryAiFixTaskTypes`).
const INSIGHT_FIX_TASK_TYPES: [CodeFixTaskType; 3] = [
    CodeFixTaskType::CodeRequest,
    CodeFixTaskType::FixException,
    CodeFixTaskType::ImproveExceptionHandling,
];

/// The statuses a run ends in (`AIRunStatusHelper.terminalStatuses`).
const TERMINAL_STATUSES: [&str; 5] = ["Completed", "NoFixFound", "Error", "Cancelled", "Stale"];

/// What of a fix names the problem it is of.
#[derive(Debug, Clone, PartialEq)]
enum Record {
    /// The record's id, in this column of the run.
    Column(&'static str, Uuid),
    /// What the run's context holds (`taskContext @> ...`).
    Context(Value),
    /// What it holds, in this repository.
    ContextInRepository(Value, Uuid),
    /// A function of a service's profile, as a Code request's context names it: the service's
    /// id (in lower case), the function, and its file ("" for a frame without one).
    ProfileFunction(String, String, String),
}

/// A problem one fix at a time is held to (`CodeFixProblem`).
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    record: Record,
    /// The recipes a fix of it is.
    task_types: Vec<CodeFixTaskType>,
}

/// What a fix's run carries that says what it is a fix of (`CodeFixRunFacts`).
#[derive(Debug, Clone, Default)]
pub struct RunFacts<'a> {
    /// Its recipe, as the run keeps it: none is an exception fix.
    pub code_fix_task_type: Option<&'a str>,
    /// The repository it works in.
    pub code_repository_id: Option<Uuid>,
    /// The exception it is about.
    pub telemetry_exception_id: Option<Uuid>,
    /// The incident it is about.
    pub incident_id: Option<Uuid>,
    /// The alert it is about.
    pub alert_id: Option<Uuid>,
    /// The AI insight it is about.
    pub ai_insight_id: Option<Uuid>,
    /// Its context.
    pub task_context: Option<&'a Value>,
}

impl RunFacts<'_> {
    /// The problems the run is a fix of (`problemsOf`): none for a reply, a request typed in
    /// Code, a GitHub task and a production review.
    pub fn problems(&self) -> Vec<Problem> {
        let recipe = CodeFixTaskType::from_database_value(self.code_fix_task_type);
        let context_text = |key: &str| {
            self.task_context
                .and_then(|context| context.get(key))
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        };
        let mut problems = Vec::new();
        let mut add = |record: Record, task_types: &[CodeFixTaskType]| {
            problems.push(Problem {
                record,
                task_types: task_types.to_vec(),
            });
        };
        match recipe.context_kind() {
            CodeFixContextKind::TelemetryException => {
                if let Some(id) = self.telemetry_exception_id {
                    add(
                        Record::Column("triggeredByTelemetryExceptionId", id),
                        &[recipe],
                    );
                }
            }
            CodeFixContextKind::IncidentOrAlertSubject => match (self.incident_id, self.alert_id) {
                (Some(id), None) => add(Record::Column("triggeredByIncidentId", id), &[recipe]),
                (None, Some(id)) => add(Record::Column("triggeredByAlertId", id), &[recipe]),
                _ => {}
            },
            CodeFixContextKind::TaskContext => {}
        }
        if let Some(id) = self.ai_insight_id {
            let record = Record::Column("triggeredByAiInsightId", id);
            if INSIGHT_FIX_TASK_TYPES.contains(&recipe) {
                add(record, &INSIGHT_FIX_TASK_TYPES);
            } else if recipe == CodeFixTaskType::FixRumUx {
                add(record, &[recipe]);
            }
        }
        match recipe {
            CodeFixTaskType::FixPerformance => {
                if let Some(trace_id) = context_text("traceId") {
                    add(Record::Context(json!({ "traceId": trace_id })), &[recipe]);
                }
            }
            CodeFixTaskType::ImproveLogging | CodeFixTaskType::ImproveTracing => {
                if let Some(service_id) = context_text("telemetryServiceId") {
                    let context = json!({ "telemetryServiceId": service_id });
                    add(Record::Context(context), &[recipe]);
                }
            }
            CodeFixTaskType::FixSensitiveDataInTelemetry => {
                let service_id = self
                    .task_context
                    .and_then(|context| context.pointer("/telemetryLeakFix/serviceId"))
                    .and_then(Value::as_str)
                    .filter(|id| Uuid::parse_str(id).is_ok());
                if let (Some(service_id), Some(repository_id)) =
                    (service_id, self.code_repository_id)
                {
                    let context =
                        json!({ "telemetryLeakFix": { "serviceId": service_id.to_lowercase() } });
                    add(
                        Record::ContextInRepository(context, repository_id),
                        &[recipe],
                    );
                }
            }
            _ => {}
        }
        problems
    }
}

/// Holds the fixes of `project_id` still until `connection`'s transaction ends: each fix is
/// decided against those written before it (`CODE_FIX_ON_ITS_WAY_LIMIT_NAME`).
pub async fn lock_project(
    connection: &mut PgConnection,
    project_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(lock_key(project_id))
        .execute(connection)
        .await?;
    Ok(())
}

/// [`lock_project`] when no other transaction holds it: whether `connection`'s transaction holds
/// it now. Nothing waits in the database.
pub async fn try_lock_project(
    connection: &mut PgConnection,
    project_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(lock_key(project_id))
        .fetch_one(connection)
        .await
}

/// The lock of a project's fixes, whichever way it is taken.
fn lock_key(project_id: Uuid) -> String {
    format!("code-fix-on-its-way:{project_id}")
}

/// Whether the run under `alias` is a fix of a problem: of one of its recipes (a run with none
/// is an exception fix), carrying its record.
fn is_fix_of(alias: &str, problem: &Problem) -> String {
    let record = match &problem.record {
        Record::Column(column, _) => format!(r#""{alias}"."{column}" = $4"#),
        Record::Context(_) => format!(r#""{alias}"."taskContext" @> $4"#),
        Record::ContextInRepository(..) => {
            format!(r#""{alias}"."taskContext" @> $4 AND "{alias}"."codeRepositoryId" = $5"#)
        }
        // A Profile item of the request's context naming the function of the service.
        Record::ProfileFunction(..) => {
            let context = format!(r#""{alias}"."taskContext" -> 'request' -> 'context'"#);
            format!(
                r#"EXISTS (SELECT 1 FROM jsonb_array_elements(CASE WHEN jsonb_typeof({context}) = 'array' THEN {context} ELSE '[]'::jsonb END) AS "item"
                    WHERE "item" ->> 'type' = 'Profile'
                      AND lower(COALESCE("item" ->> 'serviceId', '')) = $4
                      AND "item" ->> 'functionName' = $5
                      AND COALESCE("item" ->> 'fileName', '') = $6)"#
            )
        }
    };
    let unnamed = if problem.task_types.contains(&CodeFixTaskType::FixException) {
        format!(r#" OR "{alias}"."codeFixTaskType" IS NULL"#)
    } else {
        String::new()
    };
    format!(r#"({record} AND ("{alias}"."codeFixTaskType" = ANY($3){unnamed}))"#)
}

/// The turn on its way of a fix of a problem (`findTurn`): its id, the task it is a turn of,
/// and who asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnOnItsWay {
    /// The turn.
    pub turn_id: Uuid,
    /// Its task, for a later turn: the first turn's id.
    pub code_task_id: Option<Uuid>,
    /// The person who asked for it: none when OneUptime AI did on its own.
    pub user_id: Option<Uuid>,
}

impl TurnOnItsWay {
    /// The task a page links to (`taskIdOf`): its own id for a first turn.
    pub fn task_id(&self) -> Uuid {
        self.code_task_id.unwrap_or(self.turn_id)
    }
}

impl Problem {
    /// A fix of an incident or of an alert with this recipe (`ofSubject`): none for both or
    /// neither.
    pub fn of_subject(
        task_type: CodeFixTaskType,
        incident_id: Option<Uuid>,
        alert_id: Option<Uuid>,
    ) -> Option<Self> {
        let record = match (incident_id, alert_id) {
            (Some(id), None) => Record::Column("triggeredByIncidentId", id),
            (None, Some(id)) => Record::Column("triggeredByAlertId", id),
            _ => return None,
        };
        Some(Self {
            record,
            task_types: vec![task_type],
        })
    }

    /// An exception's fix, of these recipes (`ofException`).
    pub fn of_exception(telemetry_exception_id: Uuid, task_types: &[CodeFixTaskType]) -> Self {
        Self {
            record: Record::Column("triggeredByTelemetryExceptionId", telemetry_exception_id),
            task_types: task_types.to_vec(),
        }
    }

    /// An AI insight's fix: a Code task about it, of any lane's recipe - a request in Code, or
    /// an exception's own AI task (`ofInsight`).
    pub fn of_insight(insight_id: Uuid) -> Self {
        Self {
            record: Record::Column("triggeredByAiInsightId", insight_id),
            task_types: INSIGHT_FIX_TASK_TYPES.to_vec(),
        }
    }

    /// A performance fix of a trace (`ofTrace`).
    pub fn of_trace(trace_id: &str) -> Self {
        Self {
            record: Record::Context(json!({ "traceId": trace_id })),
            task_types: vec![CodeFixTaskType::FixPerformance],
        }
    }

    /// A logging or tracing improvement of a service (`ofService`).
    pub fn of_service(task_type: CodeFixTaskType, telemetry_service_id: &str) -> Self {
        Self {
            record: Record::Context(json!({ "telemetryServiceId": telemetry_service_id })),
            task_types: vec![task_type],
        }
    }

    /// A Code request that makes a function of a service's profile lighter
    /// (`ofProfileFunction`): its file is "" for a frame without one.
    pub fn of_profile_function(service_id: Uuid, function_name: &str, file_name: &str) -> Self {
        Self {
            record: Record::ProfileFunction(
                service_id.to_string().to_lowercase(),
                function_name.to_string(),
                file_name.to_string(),
            ),
            task_types: vec![CodeFixTaskType::CodeRequest],
        }
    }
}

/// Whether a fix of the problem is on its way in the project (`findTurn`): a turn queued or
/// running of a task that is a fix of it, a reply in Code included.
pub async fn is_on_its_way(
    connection: &mut PgConnection,
    project_id: Uuid,
    problem: &Problem,
) -> Result<bool, sqlx::Error> {
    Ok(find_turn_on_its_way(connection, project_id, problem)
        .await?
        .is_some())
}

/// The newest turn queued or running of a task that is a fix of the problem
/// (`findTurn`), a reply in Code included; none while no fix of it is on its way.
pub async fn find_turn_on_its_way(
    connection: &mut PgConnection,
    project_id: Uuid,
    problem: &Problem,
) -> Result<Option<TurnOnItsWay>, sqlx::Error> {
    let terminal: Vec<String> = TERMINAL_STATUSES.iter().map(ToString::to_string).collect();
    let recipes: Vec<String> = problem
        .task_types
        .iter()
        .map(|recipe| recipe.as_str().to_string())
        .collect();
    let sql = format!(
        r#"SELECT "turn"."_id", "turn"."codeTaskId", "turn"."userId"
           FROM "AIRun" AS "turn"
           LEFT JOIN "AIRun" AS "task"
             ON "task"."_id" = "turn"."codeTaskId" AND "task"."projectId" = $1
                AND "task"."runType" = 'CodeFix' AND "task"."codeTaskId" IS NULL
                AND "task"."deletedAt" IS NULL
           WHERE "turn"."projectId" = $1 AND "turn"."runType" = 'CodeFix'
             AND "turn"."deletedAt" IS NULL AND "turn"."status" <> ALL($2)
             AND ({} OR {})
           ORDER BY "turn"."createdAt" DESC, "turn"."_id" ASC
           LIMIT 1"#,
        is_fix_of("turn", problem),
        is_fix_of("task", problem)
    );
    // Every value is bound: only the problem's own column is written in.
    let query = sqlx::query_as::<_, (Uuid, Option<Uuid>, Option<Uuid>)>(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(terminal)
        .bind(recipes);
    let found = match &problem.record {
        Record::Column(_, id) => query.bind(*id),
        Record::Context(context) => query.bind(context.clone()),
        Record::ContextInRepository(context, repository_id) => {
            query.bind(context.clone()).bind(*repository_id)
        }
        Record::ProfileFunction(service_id, function_name, file_name) => query
            .bind(service_id.clone())
            .bind(function_name.clone())
            .bind(file_name.clone()),
    }
    .fetch_optional(connection)
    .await?;
    Ok(found.map(|(turn_id, code_task_id, user_id)| TurnOnItsWay {
        turn_id,
        code_task_id,
        user_id,
    }))
}

impl Problem {
    /// What a second fix of the problem is told: what OneUptime AI is already doing, and where to
    /// follow it (`getRefusal`).
    pub fn refusal(&self) -> String {
        let recipe = self.task_types.first().copied();
        let doing = match &self.record {
            // In the words Fix with AI on an exception answers with.
            Record::Column("triggeredByTelemetryExceptionId", _) => {
                let recipe = recipe.unwrap_or(CodeFixTaskType::FixException);
                return on_its_way_message(recipe).to_string();
            }
            Record::Column(column, _)
                if *column == "triggeredByIncidentId" || *column == "triggeredByAlertId" =>
            {
                let record = if *column == "triggeredByIncidentId" {
                    "incident"
                } else {
                    "alert"
                };
                if recipe == Some(CodeFixTaskType::ImproveInstrumentation) {
                    format!("improving the instrumentation this {record} needs")
                } else {
                    format!("writing a fix pull request for this {record}")
                }
            }
            Record::Column(..) => "working on this finding".to_string(),
            Record::Context(context) if context.get("traceId").is_some() => {
                "writing a performance fix for this trace".to_string()
            }
            Record::Context(_) => {
                if recipe == Some(CodeFixTaskType::ImproveTracing) {
                    "improving this service's tracing".to_string()
                } else {
                    "improving this service's logging".to_string()
                }
            }
            Record::ContextInRepository(..) => {
                "stopping this service writing sensitive data to its telemetry in this repository"
                    .to_string()
            }
            Record::ProfileFunction(..) => "working on this function".to_string(),
        };
        format!("OneUptime AI is already {doing}. Follow it in Code.")
    }
}

/// The problems a run written through the API is a fix of, read off the row as it will be
/// written (`problemsOf`): none for a run that is no fix. Ids may be written as relations.
pub fn problems_of(run: &PgRow) -> Vec<Problem> {
    if run.get("runType").and_then(Value::as_str) != Some("CodeFix") {
        return Vec::new();
    }
    let id = |column: &str| {
        run.get(column)
            .and_then(relation_id::read)
            .and_then(|id| Uuid::parse_str(id.trim()).ok())
    };
    RunFacts {
        code_fix_task_type: run
            .get("codeFixTaskType")
            .and_then(Value::as_str)
            .filter(|recipe| !recipe.is_empty()),
        code_repository_id: id("codeRepositoryId"),
        telemetry_exception_id: id("triggeredByTelemetryExceptionId"),
        incident_id: id("triggeredByIncidentId"),
        alert_id: id("triggeredByAlertId"),
        ai_insight_id: id("triggeredByAiInsightId"),
        task_context: run.get("taskContext"),
    }
    .problems()
}

/// A project's fixes while one more written through the API is decided: no other is decided
/// until this is let go of, once the run is written.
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
    /// Waits for the fixes being decided in `project`, and keeps others waiting. It waits without
    /// a database connection, which the fix being written needs.
    pub async fn hold(pool: &PgPool, project: Uuid) -> Result<Self, DbError> {
        let give_up = Instant::now() + LONGEST_WAIT;
        loop {
            let mut held = pool.begin().await.map_err(failed)?;
            if try_lock_project(&mut held, project).await.map_err(failed)? {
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
            tokio::time::sleep(BETWEEN_TRIES).outside().await;
        }
    }

    /// Refuses a fix of `problem` while one is on its way ([`is_on_its_way`]). One asked again
    /// (`is_asked_again`) is told so in its own words.
    pub async fn refuse_second_of(
        &self,
        problem: &Problem,
        is_asked_again: bool,
    ) -> Result<(), DbError> {
        let mut held = self.held.lock().await;
        let on_its_way = is_on_its_way(&mut held, self.project, problem)
            .await
            .map_err(failed)?;
        match (on_its_way, is_asked_again) {
            (false, _) => Ok(()),
            (true, true) => Err(DbError::BadData(
                CODE_TASK_TRY_AGAIN_FIX_ON_ITS_WAY_MESSAGE.to_string(),
            )),
            (true, false) => Err(DbError::BadData(problem.refusal())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: Uuid = Uuid::from_u128(7);

    fn problems(facts: &RunFacts<'_>) -> Vec<Problem> {
        facts.problems()
    }

    #[test]
    fn a_fix_is_held_to_the_record_it_carries() {
        // An exception fix, whether or not it names its recipe, and the insight it was for.
        let exception = RunFacts {
            telemetry_exception_id: Some(ID),
            ai_insight_id: Some(Uuid::from_u128(8)),
            ..RunFacts::default()
        };
        assert_eq!(
            problems(&exception),
            vec![
                Problem {
                    record: Record::Column("triggeredByTelemetryExceptionId", ID),
                    task_types: vec![CodeFixTaskType::FixException],
                },
                Problem {
                    record: Record::Column("triggeredByAiInsightId", Uuid::from_u128(8)),
                    task_types: INSIGHT_FIX_TASK_TYPES.to_vec(),
                },
            ]
        );
        let trace = json!({ "traceId": "4bf92f35" });
        let performance = RunFacts {
            code_fix_task_type: Some("FixPerformance"),
            task_context: Some(&trace),
            ..RunFacts::default()
        };
        assert_eq!(
            problems(&performance),
            vec![Problem {
                record: Record::Context(trace.clone()),
                task_types: vec![CodeFixTaskType::FixPerformance],
            }]
        );
        let leaks = json!({ "telemetryLeakFix": { "serviceId": "C0DE0000-0000-4000-8000-000000000001", "rules": [] } });
        let leak_fix = RunFacts {
            code_fix_task_type: Some("FixSensitiveDataInTelemetry"),
            code_repository_id: Some(ID),
            task_context: Some(&leaks),
            ..RunFacts::default()
        };
        assert_eq!(
            problems(&leak_fix),
            vec![Problem {
                record: Record::ContextInRepository(
                    json!({ "telemetryLeakFix": { "serviceId": "c0de0000-0000-4000-8000-000000000001" } }),
                    ID
                ),
                task_types: vec![CodeFixTaskType::FixSensitiveDataInTelemetry],
            }]
        );
    }

    #[test]
    fn a_profiles_function_is_held_by_its_service_in_lower_case_and_its_file() {
        let service = Uuid::parse_str("C0DE0000-0000-4000-8000-0000000000AB").unwrap_or(ID);
        assert_eq!(
            Problem::of_profile_function(service, "parse", "src/parse.ts"),
            Problem {
                record: Record::ProfileFunction(
                    "c0de0000-0000-4000-8000-0000000000ab".to_string(),
                    "parse".to_string(),
                    "src/parse.ts".to_string()
                ),
                task_types: vec![CodeFixTaskType::CodeRequest],
            }
        );
        // A request typed in Code that names a profile is no fix of it.
        let request = json!({ "request": { "context": [{ "type": "Profile", "serviceId": service, "functionName": "parse" }] } });
        let typed = RunFacts {
            code_fix_task_type: Some("CodeRequest"),
            task_context: Some(&request),
            ..RunFacts::default()
        };
        assert!(problems(&typed).is_empty());
    }

    #[test]
    fn what_is_no_fix_is_held_to_nothing() {
        for recipe in ["CodeRequest", "GitHubIssueFix"] {
            let facts = RunFacts {
                code_fix_task_type: Some(recipe),
                telemetry_exception_id: Some(ID),
                incident_id: Some(ID),
                ..RunFacts::default()
            };
            assert!(problems(&facts).is_empty(), "{recipe}");
        }
        // Both an incident and an alert is neither's fix.
        let both = RunFacts {
            code_fix_task_type: Some("FixFromIncident"),
            incident_id: Some(ID),
            alert_id: Some(ID),
            ..RunFacts::default()
        };
        assert!(problems(&both).is_empty());
    }

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_run_written_through_the_api_is_read_as_its_facts() {
        let incident = Uuid::from_u128(9);
        // An id written as a relation is read as one.
        let run = row(json!({
            "runType": "CodeFix", "codeFixTaskType": "FixFromIncident",
            "triggeredByIncidentId": { "_id": incident.to_string() },
        }));
        assert_eq!(
            problems_of(&run),
            vec![Problem {
                record: Record::Column("triggeredByIncidentId", incident),
                task_types: vec![CodeFixTaskType::FixFromIncident],
            }]
        );
        // A run that names no recipe is an exception's fix.
        let exception = row(json!({ "runType": "CodeFix", "triggeredByTelemetryExceptionId": ID }));
        assert_eq!(
            problems_of(&exception),
            vec![Problem {
                record: Record::Column("triggeredByTelemetryExceptionId", ID),
                task_types: vec![CodeFixTaskType::FixException],
            }]
        );
        // A chat or an investigation is no fix.
        for run_type in ["Chat", "Investigation"] {
            let other = row(json!({ "runType": run_type, "triggeredByIncidentId": incident }));
            assert!(problems_of(&other).is_empty(), "{run_type}");
        }
    }

    #[test]
    fn a_second_fix_is_told_what_is_already_being_done() {
        let told = |record: Record, task_type: CodeFixTaskType| {
            Problem {
                record,
                task_types: vec![task_type],
            }
            .refusal()
        };
        let follow = "Follow it in Code.";
        for (record, task_type, doing) in [
            (
                Record::Column("triggeredByTelemetryExceptionId", ID),
                CodeFixTaskType::FixException,
                "fixing this exception",
            ),
            (
                Record::Column("triggeredByTelemetryExceptionId", ID),
                CodeFixTaskType::WriteRegressionTest,
                "writing a regression test for this exception",
            ),
            (
                Record::Column("triggeredByTelemetryExceptionId", ID),
                CodeFixTaskType::ImproveExceptionHandling,
                "improving how this exception is handled",
            ),
            (
                Record::Column("triggeredByIncidentId", ID),
                CodeFixTaskType::FixFromIncident,
                "writing a fix pull request for this incident",
            ),
            (
                Record::Column("triggeredByAlertId", ID),
                CodeFixTaskType::ImproveInstrumentation,
                "improving the instrumentation this alert needs",
            ),
            (
                Record::Column("triggeredByAiInsightId", ID),
                CodeFixTaskType::CodeRequest,
                "working on this finding",
            ),
            (
                Record::Context(json!({ "traceId": "4bf92f35" })),
                CodeFixTaskType::FixPerformance,
                "writing a performance fix for this trace",
            ),
            (
                Record::Context(json!({ "telemetryServiceId": "s" })),
                CodeFixTaskType::ImproveTracing,
                "improving this service's tracing",
            ),
            (
                Record::Context(json!({ "telemetryServiceId": "s" })),
                CodeFixTaskType::ImproveLogging,
                "improving this service's logging",
            ),
            (
                Record::ContextInRepository(json!({}), ID),
                CodeFixTaskType::FixSensitiveDataInTelemetry,
                "stopping this service writing sensitive data to its telemetry in this repository",
            ),
            (
                Problem::of_profile_function(ID, "parse", "").record,
                CodeFixTaskType::CodeRequest,
                "working on this function",
            ),
        ] {
            assert_eq!(
                told(record, task_type),
                format!("OneUptime AI is already {doing}. {follow}")
            );
        }
    }
}
