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
//! A slow function of a profile, which a Code request names only in its context, is not held
//! here yet: nothing of this server starts such a fix.

use ou_code_host::task_type::{CodeFixContextKind, CodeFixTaskType};
use serde_json::{json, Value};
use sqlx::PgConnection;
use uuid::Uuid;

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
        .bind(format!("code-fix-on-its-way:{project_id}"))
        .execute(connection)
        .await?;
    Ok(())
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
    };
    let unnamed = if problem.task_types.contains(&CodeFixTaskType::FixException) {
        format!(r#" OR "{alias}"."codeFixTaskType" IS NULL"#)
    } else {
        String::new()
    };
    format!(r#"({record} AND ("{alias}"."codeFixTaskType" = ANY($3){unnamed}))"#)
}

/// Whether a fix of the problem is on its way in the project (`findTurn`): a turn queued or
/// running of a task that is a fix of it, a reply in Code included.
pub async fn is_on_its_way(
    connection: &mut PgConnection,
    project_id: Uuid,
    problem: &Problem,
) -> Result<bool, sqlx::Error> {
    let terminal: Vec<String> = TERMINAL_STATUSES.iter().map(ToString::to_string).collect();
    let recipes: Vec<String> = problem
        .task_types
        .iter()
        .map(|recipe| recipe.as_str().to_string())
        .collect();
    let sql = format!(
        r#"SELECT EXISTS (
               SELECT 1 FROM "AIRun" AS "turn"
               LEFT JOIN "AIRun" AS "task"
                 ON "task"."_id" = "turn"."codeTaskId" AND "task"."projectId" = $1
                    AND "task"."runType" = 'CodeFix' AND "task"."codeTaskId" IS NULL
                    AND "task"."deletedAt" IS NULL
               WHERE "turn"."projectId" = $1 AND "turn"."runType" = 'CodeFix'
                 AND "turn"."deletedAt" IS NULL AND "turn"."status" <> ALL($2)
                 AND ({} OR {})
           )"#,
        is_fix_of("turn", problem),
        is_fix_of("task", problem)
    );
    // Every value is bound: only the problem's own column is written in.
    let query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(terminal)
        .bind(recipes);
    match &problem.record {
        Record::Column(_, id) => query.bind(*id),
        Record::Context(context) => query.bind(context.clone()),
        Record::ContextInRepository(context, repository_id) => {
            query.bind(context.clone()).bind(*repository_id)
        }
    }
    .fetch_one(connection)
    .await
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
}
