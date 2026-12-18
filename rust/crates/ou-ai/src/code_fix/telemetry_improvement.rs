//! AI SRE - a service's logging or tracing improved (Node's `TelemetryImprovementTaskTrigger`
//! and `Utils/Suggestions/TelemetryImprovementSuggestion`): one click on a service's Logs or
//! Traces page opens a pull request that improves its logging (`ImproveLogging`) or its tracing
//! (`ImproveTracing`) without changing what it does.
//!
//! The click starts a code task on the person's behalf, so it is held to the repositories they
//! may use in Code ([`super::start_gate`]) - their pick, or the one named like the service among
//! theirs - and to what Code's gate says. One of each recipe at a time for a service; there is
//! no automatic form. The page asks first ([`suggestion_for_service`]) and draws the card only
//! when the same gates would let the click through.

use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::on_its_way::{find_turn_on_its_way, Problem};
use super::start_gate::{repository_choices, Refusals, ResolutionFacts};
use super::subject_run::{enqueue, has_connected_repository, SubjectRun};
use super::suggested_fixes::SuggestedFixes;
use super::suggestion::{code_fix_offer, Offer, OfferInput};
use crate::governance::AI_DISABLED_MESSAGE;

/// `NO_CONNECTED_REPOSITORY_FOR_IMPROVEMENT_MESSAGE`.
pub const NO_CONNECTED_REPOSITORY_FOR_IMPROVEMENT_MESSAGE: &str = "No connected repository exists for this project, so the agent has nowhere to open the pull request. Connect one in Code.";

/// `PICK_A_REPOSITORY_FOR_THE_IMPROVEMENT_MESSAGE`.
pub const PICK_A_REPOSITORY_FOR_THE_IMPROVEMENT_MESSAGE: &str = "Several repositories are connected, and none could be matched to this service. Pick the one that holds its code.";

/// Whether the recipe is one of a service's telemetry.
pub fn is_telemetry_improvement(task_type: CodeFixTaskType) -> bool {
    matches!(
        task_type,
        CodeFixTaskType::ImproveLogging | CodeFixTaskType::ImproveTracing
    )
}

/// What a service's page offers (`TelemetryImprovementSuggestion`).
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetryImprovementSuggestion {
    /// What the card offers.
    pub offer: Offer,
    /// InProgress: the improvement's task in Code.
    pub task_id: Option<Uuid>,
    /// Act, when several repositories the person may use are connected and none is named like
    /// the service: those to pick from.
    pub repositories: Vec<Value>,
}

impl TelemetryImprovementSuggestion {
    /// `NO_TELEMETRY_IMPROVEMENT_SUGGESTION`.
    pub fn none() -> Self {
        Self {
            offer: Offer::None,
            task_id: None,
            repositories: Vec::new(),
        }
    }

    /// `telemetryImprovementSuggestionToJSON`.
    pub fn to_json(&self) -> Value {
        json!({
            "offer": self.offer.as_str(),
            "aiRunId": self.task_id.map(|id| id.to_string()),
            "repositories": self.repositories,
        })
    }
}

/// `getTelemetryImprovementOffer`: always applicable, never backed by evidence on screen - so a
/// missing repository or a blocked gate offers nothing rather than a setup step.
pub fn telemetry_improvement_offer(
    is_ai_enabled: bool,
    has_active_fix: bool,
    has_connected_repository: bool,
    is_blocked: bool,
) -> Offer {
    code_fix_offer(OfferInput {
        is_ai_enabled,
        applies: true,
        has_active_fix,
        has_finished_fix: false,
        has_connected_repository,
        is_blocked,
        is_backed_by_evidence: false,
    })
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!(
        "a service's telemetry improvement could not be decided: {error}"
    ))
}

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// The service of the project, by name, read as OneUptime: the caller has checked the person may
/// read it. None when it is not the project's.
async fn service_of_project(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
) -> Result<Option<String>, DbError> {
    let name: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "name" FROM "Service" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(service_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    Ok(name.map(|name| name.unwrap_or_default()))
}

/// Whether the project has AI on.
async fn is_ai_enabled(pool: &PgPool, project_id: Uuid) -> Result<bool, DbError> {
    let on: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("enableAi", TRUE) FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    Ok(on == Some(true))
}

/// The context an improvement carries (`buildTaskContext`): the service.
fn task_context(service_id: Uuid, service_name: &str) -> Map<String, Value> {
    let mut context = Map::from_iter([(
        "telemetryServiceId".to_string(),
        json!(service_id.to_string()),
    )]);
    if !service_name.is_empty() {
        context.insert("serviceName".to_string(), json!(service_name));
    }
    context
}

/// `getSuggestion`: what a service's Logs or Traces page offers for `task_type`, decided by the
/// gates the click is held to, for `reader` - who may read the service, as the caller checked.
pub async fn suggestion_for_service(
    fixes: &SuggestedFixes,
    project_id: Uuid,
    service_id: Uuid,
    task_type: CodeFixTaskType,
    reader: &InteractionProps,
) -> Result<TelemetryImprovementSuggestion, DbError> {
    let (db, pool) = (fixes.db(), fixes.pool());
    if !is_telemetry_improvement(task_type) || !is_ai_enabled(pool, project_id).await? {
        return Ok(TelemetryImprovementSuggestion::none());
    }
    let problem = Problem::of_service(task_type, &service_id.to_string());
    let mut connection = pool.acquire().await.map_err(failed)?;
    let active = find_turn_on_its_way(&mut connection, project_id, &problem)
        .await
        .map_err(failed)?;
    drop(connection);
    let active_task = active.map(|turn| turn.task_id());
    if let Some(task_id) = active_task {
        let readable = fixes
            .runs(project_id)
            .readable_ids(&[task_id], reader)
            .await?;
        if !readable.contains(&task_id) {
            return Ok(TelemetryImprovementSuggestion::none());
        }
    }
    let mut has_connected =
        active.is_some() || has_connected_repository(db, pool, project_id, None).await?;
    let mut is_blocked = false;
    let mut repositories = Vec::new();
    if active.is_none() && has_connected {
        let start_gate = fixes.start_gate();
        let usage = start_gate.usable_repositories(project_id, reader).await?;
        has_connected = usage.connected_count > 0;
        if has_connected {
            // None of them theirs to ask AI in: the card draws nothing for what stops it.
            if usage.usable.is_empty() {
                return Ok(TelemetryImprovementSuggestion::none());
            }
            let service_name = service_of_project(pool, project_id, service_id)
                .await?
                .filter(|name| !name.is_empty());
            let start = start_gate
                .check(
                    reader,
                    project_id,
                    &ResolutionFacts {
                        stack_trace: None,
                        service_name,
                    },
                    &usage.allowance,
                )
                .await;
            is_blocked = start.blocker.is_some();
            if start.code_repository_id.is_none() {
                repositories = repository_choices(&usage);
            }
        }
    }
    let offer = telemetry_improvement_offer(true, active.is_some(), has_connected, is_blocked);
    Ok(TelemetryImprovementSuggestion {
        offer,
        task_id: active_task.filter(|_| offer == Offer::InProgress),
        // One repository is no choice; a pick is the card's own step.
        repositories: if offer == Offer::Act && repositories.len() > 1 {
            repositories
        } else {
            Vec::new()
        },
    })
}

/// What a person's click on "Improve logging / tracing with AI" asks.
#[derive(Debug, Clone)]
pub struct ImprovementAsked<'a> {
    /// The project of the service.
    pub project_id: Uuid,
    /// The service.
    pub service_id: Uuid,
    /// `ImproveLogging` or `ImproveTracing`.
    pub task_type: CodeFixTaskType,
    /// Who clicked.
    pub user_id: Uuid,
    /// Their permissions, pinned to the project.
    pub person: &'a InteractionProps,
    /// The repository they picked, when the card asked for a pick.
    pub picked_repository_id: Option<Uuid>,
}

/// `createTelemetryImprovementTask`: queues the improvement for the person, and answers its run.
/// Refused, naming the gate: a recipe of no service's telemetry, AI off, a service not the
/// project's, no connected repository, one of the recipe on its way for the service, a
/// repository the person may not use, what Code's gate says, or a pick to make. The caller has
/// checked the person may read the service.
pub async fn create_improvement(
    fixes: &SuggestedFixes,
    asked: ImprovementAsked<'_>,
) -> Result<Uuid, DbError> {
    let (db, pool) = (fixes.db(), fixes.pool());
    if !is_telemetry_improvement(asked.task_type) {
        return Err(bad(format!(
            "Task type \"{}\" is not a telemetry-improvement recipe. Supported: ImproveLogging, ImproveTracing.",
            asked.task_type.as_str()
        )));
    }
    if !is_ai_enabled(pool, asked.project_id).await? {
        return Err(bad(AI_DISABLED_MESSAGE));
    }
    let Some(service_name) = service_of_project(pool, asked.project_id, asked.service_id).await?
    else {
        return Err(bad("Telemetry service not found."));
    };
    if !has_connected_repository(db, pool, asked.project_id, None).await? {
        return Err(bad(NO_CONNECTED_REPOSITORY_FOR_IMPROVEMENT_MESSAGE));
    }
    let problem = Problem::of_service(asked.task_type, &asked.service_id.to_string());
    let mut connection = pool.acquire().await.map_err(failed)?;
    if find_turn_on_its_way(&mut connection, asked.project_id, &problem)
        .await
        .map_err(failed)?
        .is_some()
    {
        let recipe = if asked.task_type == CodeFixTaskType::ImproveLogging {
            "improve-logging"
        } else {
            "improve-tracing"
        };
        return Err(bad(format!(
            "An {recipe} task is already queued or running for this service. Track its progress in Code."
        )));
    }
    drop(connection);
    let mut context = task_context(asked.service_id, &service_name);
    let code_repository_id = fixes
        .start_gate()
        .decide_repository(
            asked.project_id,
            &mut context,
            asked.person,
            asked.picked_repository_id,
            &ResolutionFacts {
                stack_trace: None,
                service_name: Some(service_name).filter(|name| !name.is_empty()),
            },
            Refusals {
                no_connected_repository: NO_CONNECTED_REPOSITORY_FOR_IMPROVEMENT_MESSAGE,
                pick_a_repository: PICK_A_REPOSITORY_FOR_THE_IMPROVEMENT_MESSAGE,
            },
        )
        .await?;
    enqueue(
        db,
        pool,
        SubjectRun {
            project_id: asked.project_id,
            task_type: Some(asked.task_type),
            user_id: Some(asked.user_id),
            task_context: context,
            code_repository_id: Some(code_repository_id),
            ..SubjectRun::default()
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_backed_by_no_evidence_offers_nothing_it_cannot_do() {
        assert_eq!(
            telemetry_improvement_offer(true, false, true, false),
            Offer::Act
        );
        assert_eq!(
            telemetry_improvement_offer(true, true, true, false),
            Offer::InProgress
        );
        // No repository, or blocked: nothing, rather than a setup step.
        assert_eq!(
            telemetry_improvement_offer(true, false, false, false),
            Offer::None
        );
        assert_eq!(
            telemetry_improvement_offer(true, false, true, true),
            Offer::None
        );
        assert_eq!(
            telemetry_improvement_offer(false, false, true, false),
            Offer::None
        );
        assert!(is_telemetry_improvement(CodeFixTaskType::ImproveTracing));
        assert!(!is_telemetry_improvement(CodeFixTaskType::FixPerformance));
        assert_eq!(
            TelemetryImprovementSuggestion::none().to_json(),
            json!({ "offer": "None", "aiRunId": null, "repositories": [] })
        );
    }
}
