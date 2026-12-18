//! The pull request for a problem OneUptime found in a service's traces (Node's
//! `TraceInsightFix`), asked for by a person on the finding: a Code task in the repository that
//! holds the code, one that makes a slow operation faster, fixes a failing one, or adds the
//! tracing an operation or a service lacks ([`crate::insight_scan::trace_insight`]).
//!
//! The request is the finding said plainly, with the request it was read from as a Trace context
//! (read now: spans expire) and what OneUptime found in it as a note - the deterministic
//! findings, the error, the code locations - so the task keeps its evidence whatever happens to
//! the spans. The repository is the one the code locations or the error's stack trace are found
//! in, else the one named like the service, else the only one there is
//! (`CodeRepositoryService.resolveRepositoryForException`), of the ones the person may ask in.
//!
//! The suggestion ([`suggestion`]) is decided by the gates the create route
//! ([`create_fix_task`]) enforces, in the same order: AI on; the finding open, readable, with
//! trace evidence and no fix linked; no task about it on its way; a repository the person may
//! ask in; and what Code's gate says for it.

use ou_code_host::allowance::CodeRepositoryAllowance;
use ou_db_pg::{DbError, InteractionProps};
use uuid::Uuid;

use super::subject_run::{has_connected_repository, is_ai_enabled};
use super::suggestion::Offer;
use super::telemetry_ai_fix::{
    active_task_id_for_insight, askable_repositories, in_progress_suggestion, link_insight,
    read_lane_finding, telemetry_ai_fix_offer, LaneFinding, TelemetryAiFixAsked,
    TelemetryAiFixBlocker, TelemetryAiFixOfferInput, TelemetryAiFixRepository,
    TelemetryAiFixSuggestion,
};
use crate::code_task::access::Repository;
use crate::code_task::context::{ContextBuilder, ContextInput, MAX_NOTE_LENGTH};
use crate::code_task::readiness::ExceptionTrace;
use crate::code_task::{start_task, CodeTaskApiState, StartedTask, TurnLinks};
use crate::governance::AI_DISABLED_MESSAGE;
use crate::insight_scan::exception_text::slice_utf16;
use crate::insight_scan::trace_insight::{
    build_trace_fix_evidence_note, build_trace_fix_request_message, trace_insight_stack_trace,
    TraceInsightEvidence,
};
use crate::telemetry_ai::lanes::TelemetryAiLane;

/// `TRACE_FIX_INSIGHT_NOT_FOUND_MESSAGE`.
pub const TRACE_FIX_INSIGHT_NOT_FOUND_MESSAGE: &str =
    "That finding is not one of this project's trace findings, or you cannot see it.";

/// `TRACE_FIX_INSIGHT_CLOSED_MESSAGE`.
pub const TRACE_FIX_INSIGHT_CLOSED_MESSAGE: &str =
    "That finding is closed. Reopen it to ask for a fix.";

/// `TRACE_FIX_INSIGHT_HAS_FIX_MESSAGE`.
pub const TRACE_FIX_INSIGHT_HAS_FIX_MESSAGE: &str =
    "A pull request was already asked for this finding. Follow it from the finding.";

/// `TRACE_FIX_ALREADY_RUNNING_MESSAGE`.
pub const TRACE_FIX_ALREADY_RUNNING_MESSAGE: &str =
    "OneUptime AI is already working on this finding. Follow it in Code.";

/// `TRACE_FIX_PICK_REPOSITORY_MESSAGE`.
pub const TRACE_FIX_PICK_REPOSITORY_MESSAGE: &str = "Pick the repository that holds this code.";

/// `TRACE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE`.
pub const TRACE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE: &str =
    "That repository is not connected, or you cannot ask AI to work in it.";

fn bad(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

/// `getEvidence`: the trace evidence of a finding of the Traces lane, when it holds any to fix
/// by.
pub(crate) fn trace_evidence(finding: &LaneFinding) -> Option<TraceInsightEvidence> {
    let insight_types = TelemetryAiLane::Trace.definition().insight_types;
    if !insight_types.contains(&finding.insight_type.as_str()) {
        return None;
    }
    TraceInsightEvidence::from_json(finding.evidence.get("trace")?)
}

/// A trace finding the person may read, of this project, with its evidence; none when there is
/// none they may read, or it holds no trace evidence.
async fn read_finding(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<Option<(LaneFinding, TraceInsightEvidence)>, DbError> {
    let insight_types = TelemetryAiLane::Trace.definition().insight_types;
    let finding = read_lane_finding(code, person, project_id, insight_id, insight_types).await?;
    Ok(finding.and_then(|finding| {
        let evidence = trace_evidence(&finding)?;
        Some((finding, evidence))
    }))
}

/// `resolveRepository`: the repository the finding's code is in, of `allowed`: where its code
/// locations or its error's stack trace are found, else the one named like the service, else
/// the only one. None when there is no telling.
async fn resolve_repository(
    code: &CodeTaskApiState,
    project_id: Uuid,
    evidence: &TraceInsightEvidence,
    service_name: &str,
    allowed: &[Repository],
) -> Option<Uuid> {
    let stack_trace = trace_insight_stack_trace(evidence);
    let allowance = CodeRepositoryAllowance {
        is_every_repository: false,
        repository_ids: allowed
            .iter()
            .map(|repository| repository.id.to_string().to_lowercase())
            .collect(),
    };
    let service_name = (!service_name.is_empty()).then_some(service_name);
    match code
        .fix_readiness()
        .resolve_for_run(
            project_id,
            ExceptionTrace::reported(stack_trace.as_deref()),
            service_name,
            &allowance,
        )
        .await
    {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::debug!(
                "AI: could not tell which repository holds a trace finding's code: {error}"
            );
            None
        }
    }
}

/// `buildContext`: what the task is given - the request the evidence was read from, as a Trace
/// context read now (left out when it cannot be read any more: its spans expired, or the person
/// may not read traces) - and what OneUptime found, as a note.
async fn build_context(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    evidence: &TraceInsightEvidence,
) -> Result<Vec<serde_json::Value>, DbError> {
    let builder = ContextBuilder {
        db: code.db(),
        props: person,
        project_id,
        telemetry: code.telemetry().map(|reads| &**reads),
        source_maps: Some(code.pool()),
    };
    let mut items = Vec::new();
    if let Some(trace_id) = evidence
        .sample_trace_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        let trace = ContextInput::Trace {
            trace_id: trace_id.to_string(),
        };
        match builder.build(&[trace]).await {
            Ok(built) => items.extend(built),
            Err(error) => tracing::debug!(
                "AI: the trace {trace_id} of a trace finding could not be read for its fix; the note carries the evidence: {error}"
            ),
        }
    }
    let note = build_trace_fix_evidence_note(evidence);
    let note = ContextInput::Note {
        text: slice_utf16(&note, MAX_NOTE_LENGTH).to_string(),
    };
    items.extend(builder.build(&[note]).await?);
    Ok(items)
}

/// `getSuggestion`: what a trace finding offers for "Fix with AI", decided by the gates the
/// create route enforces, in the same order. A finding the person may not read has nothing to
/// suggest.
pub async fn suggestion(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<TelemetryAiFixSuggestion, DbError> {
    if !is_ai_enabled(code.pool(), project_id).await? {
        return Ok(TelemetryAiFixSuggestion::none());
    }
    let Some((finding, evidence)) = read_finding(code, person, project_id, insight_id).await?
    else {
        return Ok(TelemetryAiFixSuggestion::none());
    };
    if finding.fix_ai_run_id.is_some() || finding.is_closed() {
        return Ok(TelemetryAiFixSuggestion::none());
    }
    if let Some(task_id) = active_task_id_for_insight(code.pool(), project_id, insight_id).await? {
        // Read as its task's own page reads it, for the person.
        return in_progress_suggestion(code.pool(), project_id, task_id, person).await;
    }
    let askable = askable_repositories(code, person, project_id).await?;
    let Some(first) = askable.first() else {
        // Repositories are connected, but none the person may ask in: nothing they could do
        // here would start the fix.
        if has_connected_repository(code.db(), code.pool(), project_id, None).await? {
            return Ok(TelemetryAiFixSuggestion::none());
        }
        return Ok(TelemetryAiFixSuggestion::of_offer(telemetry_ai_fix_offer(
            TelemetryAiFixOfferInput {
                is_ai_enabled: true,
                is_fixable: true,
                has_active_fix: false,
                has_connected_repository: false,
                blocker: None,
            },
        )));
    };
    let resolved_id = resolve_repository(
        code,
        project_id,
        &evidence,
        finding.service_name(),
        &askable,
    )
    .await;
    let resolved = resolved_id.and_then(|id| askable.iter().find(|repository| repository.id == id));
    let gate_repository = resolved.unwrap_or(first);
    let blocker = code
        .gate()
        .blocker(person, project_id, Some(gate_repository), true)
        .await
        .map(|blocker| TelemetryAiFixBlocker::of(&blocker, Some(gate_repository.id)));
    let offer = telemetry_ai_fix_offer(TelemetryAiFixOfferInput {
        is_ai_enabled: true,
        is_fixable: true,
        has_active_fix: false,
        has_connected_repository: true,
        blocker,
    });
    match offer.offer {
        Offer::None => Ok(TelemetryAiFixSuggestion::none()),
        Offer::SetUp => Ok(TelemetryAiFixSuggestion::of_offer(offer)),
        _ => Ok(TelemetryAiFixSuggestion {
            offer: offer.offer,
            blocker: offer.blocker,
            repository: resolved.map(TelemetryAiFixRepository::of),
            repositories: match resolved {
                Some(_) => Vec::new(),
                None => askable.iter().map(TelemetryAiFixRepository::of).collect(),
            },
            task_id: None,
            is_hidden: false,
            recipe: None,
        }),
    }
}

/// `createFixTask`: starts the fix a person asked for on a trace finding - a Code task in the
/// repository that holds its code, under their own permissions - and answers the task. Every
/// gate of [`suggestion`] is checked again; each refusal says which.
pub async fn create_fix_task(
    code: &CodeTaskApiState,
    asked: TelemetryAiFixAsked<'_>,
) -> Result<Uuid, DbError> {
    let TelemetryAiFixAsked {
        project_id,
        insight_id,
        user_id,
        person,
        repository_id,
    } = asked;
    // The project's one AI switch, before anything else is read.
    if !is_ai_enabled(code.pool(), project_id).await? {
        return Err(bad(AI_DISABLED_MESSAGE));
    }
    let Some((finding, evidence)) = read_finding(code, person, project_id, insight_id).await?
    else {
        return Err(bad(TRACE_FIX_INSIGHT_NOT_FOUND_MESSAGE));
    };
    if finding.is_closed() {
        return Err(bad(TRACE_FIX_INSIGHT_CLOSED_MESSAGE));
    }
    if finding.fix_ai_run_id.is_some() {
        return Err(bad(TRACE_FIX_INSIGHT_HAS_FIX_MESSAGE));
    }
    if active_task_id_for_insight(code.pool(), project_id, finding.id)
        .await?
        .is_some()
    {
        return Err(bad(TRACE_FIX_ALREADY_RUNNING_MESSAGE));
    }
    let askable = askable_repositories(code, person, project_id).await?;
    let chosen = match repository_id {
        Some(picked) => {
            if !askable.iter().any(|repository| repository.id == picked) {
                return Err(bad(TRACE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE));
            }
            Some(picked)
        }
        None if askable.is_empty() => None,
        None => {
            resolve_repository(
                code,
                project_id,
                &evidence,
                finding.service_name(),
                &askable,
            )
            .await
        }
    };
    let Some(repository) =
        chosen.and_then(|id| askable.iter().find(|repository| repository.id == id))
    else {
        return Err(bad(if askable.is_empty() {
            TRACE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE
        } else {
            TRACE_FIX_PICK_REPOSITORY_MESSAGE
        }));
    };
    if let Some(blocker) = code
        .gate()
        .blocker(person, project_id, Some(repository), true)
        .await
    {
        return Err(DbError::BadData(blocker.message));
    }
    let message = build_trace_fix_request_message(&evidence, finding.service_name(), false);
    let context = build_context(code, person, project_id, &evidence).await?;
    let task_id = start_task(
        code,
        project_id,
        StartedTask {
            user_id: Some(user_id),
            repository_id: repository.id,
            message: &message,
            context,
            // Written only while no fix of the finding is on its way, decided with the write:
            // two asked at once start one.
            ai_insight_id: Some(finding.id),
            holds_to: &[],
            base_branch: None,
            links: TurnLinks::default(),
        },
    )
    .await?;
    link_insight(code.pool(), project_id, finding.id, task_id).await?;
    Ok(task_id)
}
