//! What starts the investigation of an incident or an alert that a person asks for: what
//! refuses one that would not run now, the end of a rule's wait, and a new run on the
//! investigation queue.

use uuid::Uuid;

use super::{
    investigation_wait, AiRunRefusal, InvestigationWait, SubjectKind, AI_CREDITS_USED_UP, AI_OFF,
    ALERT_TOKEN_LIMIT_PAUSED, ALERT_TOKEN_LIMIT_USED_UP, ALREADY_INVESTIGATED, DAILY_LIMIT_REACHED,
    INCIDENT_TOKEN_LIMIT_PAUSED, INCIDENT_TOKEN_LIMIT_USED_UP, INVESTIGATION_NOT_QUEUED,
    INVESTIGATION_NOT_STARTED, NO_PROVIDER_TO_INVESTIGATE,
};
use crate::ai_rules::picked_llm_provider_id;
use crate::investigation_start::{
    enqueue_investigation, first_monitor_id, set_wait, Admission, InvestigationStarter,
    InvestigationToQueue,
};
use crate::run_queue::{
    DAILY_BUDGET_EXHAUSTED, INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING,
};
use crate::usage::AutonomousBudgetStatus;

/// The refusal of what stops OneUptime AI (`INVESTIGATION_NOT_STARTED_REFUSALS`). Automatic
/// investigation being off does not: this is someone asking.
fn disabled_refusal(code: &str) -> Option<AiRunRefusal> {
    match code {
        "ai_disabled" => Some(AI_OFF),
        PROVIDER_MISSING => Some(NO_PROVIDER_TO_INVESTIGATE),
        INSUFFICIENT_AI_BALANCE => Some(AI_CREDITS_USED_UP),
        PROJECT_DAILY_LIMIT_REACHED => Some(DAILY_LIMIT_REACHED),
        _ => None,
    }
}

/// The refusal of a record's own daily token limit (`getRecordAiTokenLimitRefusal`): a limit
/// of 0 pauses the work until it is raised, and waiting for midnight does not lift it.
fn token_limit_refusal(kind: SubjectKind, budget: Option<&AutonomousBudgetStatus>) -> AiRunRefusal {
    let is_paused = budget
        .and_then(|budget| budget.limit_in_tokens)
        .is_some_and(|limit| limit <= 0);
    match (kind, is_paused) {
        (SubjectKind::Incident, true) => INCIDENT_TOKEN_LIMIT_PAUSED,
        (SubjectKind::Incident, false) => INCIDENT_TOKEN_LIMIT_USED_UP,
        (SubjectKind::Alert, true) => ALERT_TOKEN_LIMIT_PAUSED,
        (SubjectKind::Alert, false) => ALERT_TOKEN_LIMIT_USED_UP,
    }
}

/// Refuses what would not run now: what stops OneUptime AI for the project, then the record's
/// own daily token limit. `otherwise` is said for a limit that could not be read.
pub(super) async fn refuse_what_would_not_run(
    starter: &InvestigationStarter<'_>,
    project_id: Uuid,
    kind: SubjectKind,
    subject_id: Uuid,
    otherwise: AiRunRefusal,
) -> Result<(), AiRunRefusal> {
    match starter
        .disabled_code(project_id, kind.rule_entity(), subject_id)
        .await
    {
        Ok(Some(code)) => {
            if let Some(refusal) = disabled_refusal(code) {
                return Err(refusal);
            }
        }
        Ok(None) => {}
        Err(err) => tracing::error!("AI: could not read what stops OneUptime AI: {err}"),
    }
    match starter
        .cost_gate(project_id, kind.rule_entity(), subject_id)
        .await
    {
        None => Ok(()),
        Some(skip) if skip.code == DAILY_BUDGET_EXHAUSTED => {
            Err(token_limit_refusal(kind, skip.budget.as_ref()))
        }
        Some(skip) => Err(disabled_refusal(skip.code).unwrap_or(otherwise)),
    }
}

/// Starts the investigation of a record that waits for its rule's time now
/// (`InvestigationRuleWait.startNow`): one run, which says how long it waited, and the wait
/// ends with it.
pub(super) async fn start_waiting_now(
    starter: &InvestigationStarter<'_>,
    project_id: Uuid,
    kind: SubjectKind,
    subject_id: Uuid,
    wait: InvestigationWait,
) -> Result<Uuid, AiRunRefusal> {
    let pool = starter.pool;
    let entity = kind.rule_entity();
    let llm_provider_id = picked_llm_provider_id(pool, project_id, entity, subject_id).await;
    refuse_what_would_not_run(
        starter,
        project_id,
        kind,
        subject_id,
        INVESTIGATION_NOT_STARTED,
    )
    .await?;
    let queued = enqueue_investigation(
        pool,
        InvestigationToQueue {
            project_id,
            entity,
            subject_id,
            llm_provider_id,
            monitor_id: first_monitor_id(pool, project_id, entity, subject_id).await,
            rule_wait_minutes: Some(wait.wait_minutes),
            admission: Admission::NoRunAtAll,
        },
    )
    .await;
    let run_id = match queued {
        Ok(Some(run_id)) => run_id,
        Ok(None) => return Err(ALREADY_INVESTIGATED),
        Err(err) => {
            tracing::error!(
                "AI: could not start the waiting investigation of {} {subject_id} now: {err}",
                kind.name()
            );
            return Err(INVESTIGATION_NOT_STARTED);
        }
    };
    // No longer waiting, while it still waits until the time read.
    set_wait(
        pool,
        project_id,
        entity,
        subject_id,
        Some(wait.wait_until),
        None,
    )
    .await;
    Ok(run_id)
}

/// Starts the investigation of a record that somebody asks Ask AI for, by its rules' LLM
/// provider and under its own token limit. One a rule makes wait starts now. `None` when one
/// is running by now.
pub(crate) async fn start_asked_for(
    starter: &InvestigationStarter<'_>,
    project_id: Uuid,
    kind: SubjectKind,
    subject_id: Uuid,
) -> Result<Option<Uuid>, AiRunRefusal> {
    let pool = starter.pool;
    let entity = kind.rule_entity();
    let waiting = investigation_wait(pool, kind, project_id, subject_id)
        .await
        .ok()
        .flatten();
    if let Some(wait) = waiting {
        return start_waiting_now(starter, project_id, kind, subject_id, wait)
            .await
            .map(Some);
    }
    let llm_provider_id = picked_llm_provider_id(pool, project_id, entity, subject_id).await;
    refuse_what_would_not_run(
        starter,
        project_id,
        kind,
        subject_id,
        INVESTIGATION_NOT_QUEUED,
    )
    .await?;
    enqueue_investigation(
        pool,
        InvestigationToQueue {
            project_id,
            entity,
            subject_id,
            llm_provider_id,
            monitor_id: first_monitor_id(pool, project_id, entity, subject_id).await,
            rule_wait_minutes: None,
            admission: Admission::NoLiveRun,
        },
    )
    .await
    .map_err(|err| {
        tracing::error!("AI: failed to enqueue investigation run: {err}");
        INVESTIGATION_NOT_QUEUED
    })
}
