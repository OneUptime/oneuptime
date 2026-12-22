//! The pull request for a problem OneUptime found in a service's traces, logs or metrics,
//! asked for by a person on the finding (Node's `TraceInsightFix`, `LogInsightFix` and
//! `MetricInsightFix`, which differ only in the evidence they read): a Code task in the
//! repository that holds the code, under the person's own permissions.
//!
//! The request is the finding said plainly, with a request it was read in as a Trace context
//! (read now: spans expire) and what OneUptime found as a note, so the task keeps its evidence
//! whatever happens to the telemetry. The repository is the one the finding's code locations (or
//! its error's stack trace) are found in, else the one named like the service, else the only one
//! there is (`CodeRepositoryService.resolveRepositoryForException`), of the ones the person may
//! ask in.
//!
//! The suggestion ([`suggestion`]) is decided by the gates the create route
//! ([`create_fix_task`]) enforces, in the same order: AI on; the finding open, readable, with
//! evidence to fix by and no fix linked; no task about it on its way; a repository the person
//! may ask in; and what Code's gate says for it.
//!
//! OneUptime opens the same request on its own when the lane's AI rules say so
//! ([`start_on_its_own`], `startOrSkip`), as its own task, in a repository the rules allow.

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
use super::telemetry_ai_routing::{
    daily_share_skip, fix_on_its_way, has_allowed_repository, repository_to_fix_in, AutomaticFix,
    FixSkip,
};
use crate::ai_rules::TelemetryWork;
use crate::code_task::access::Repository;
use crate::code_task::context::{ContextBuilder, ContextInput, MAX_NOTE_LENGTH};
use crate::code_task::readiness::ExceptionTrace;
use crate::code_task::{start_task, CodeTaskApiState, StartedTask, TurnLinks};
use crate::governance::AI_DISABLED_MESSAGE;
use crate::insight_scan::exception_text::slice_utf16;
use crate::telemetry_ai::lanes::TelemetryAiLane;

/// `*_FIX_INSIGHT_CLOSED_MESSAGE`.
pub const REQUEST_FIX_INSIGHT_CLOSED_MESSAGE: &str =
    "That finding is closed. Reopen it to ask for a fix.";

/// `*_FIX_INSIGHT_HAS_FIX_MESSAGE`.
pub const REQUEST_FIX_INSIGHT_HAS_FIX_MESSAGE: &str =
    "A pull request was already asked for this finding. Follow it from the finding.";

/// `*_FIX_ALREADY_RUNNING_MESSAGE`.
pub const REQUEST_FIX_ALREADY_RUNNING_MESSAGE: &str =
    "OneUptime AI is already working on this finding. Follow it in Code.";

/// `*_FIX_PICK_REPOSITORY_MESSAGE`.
pub const REQUEST_FIX_PICK_REPOSITORY_MESSAGE: &str = "Pick the repository that holds this code.";

/// `*_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE`.
pub const REQUEST_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE: &str =
    "That repository is not connected, or you cannot ask AI to work in it.";

/// What a finding asks of its Code request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FindingRequest {
    /// What the AI is asked, as the person asks it: its first line is the task's title.
    pub(crate) message: String,
    /// What OneUptime found, in plain text.
    pub(crate) note: String,
    /// The code the finding names, as a stack trace the repository resolver reads.
    pub(crate) stack_trace: Option<String>,
    /// A request it was read in, attached as a Trace context.
    pub(crate) sample_trace_id: Option<String>,
}

/// A lane whose findings' fixes are Code requests.
pub(crate) trait RequestLane: Sync {
    /// The lane.
    fn lane(&self) -> TelemetryAiLane;

    /// What a finding that is none of the lane's, or that the person may not read, is told
    /// (`*_FIX_INSIGHT_NOT_FOUND_MESSAGE`).
    fn not_found_message(&self) -> &'static str;

    /// The request a finding of the lane asks for, as a person asks it or as OneUptime asks it
    /// on its own - none when it holds no evidence to fix by (`getEvidence`, `buildContext`,
    /// `build*FixRequestMessage`).
    fn request_of(
        &self,
        finding: &LaneFinding,
        is_started_by_oneuptime: bool,
    ) -> Option<FindingRequest>;
}

fn bad(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

/// `readInsight` and `getEvidence`: a finding of the lane the person may read, of this project,
/// with the request it asks for; none when there is none they may read, or it holds no
/// evidence.
async fn read_finding(
    code: &CodeTaskApiState,
    lane: &dyn RequestLane,
    person: &InteractionProps,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<Option<(LaneFinding, FindingRequest)>, DbError> {
    let insight_types = lane.lane().definition().insight_types;
    let finding = read_lane_finding(code, person, project_id, insight_id, insight_types).await?;
    Ok(finding.and_then(|finding| {
        let request = lane.request_of(&finding, false)?;
        Some((finding, request))
    }))
}

/// `resolveRepository`: the repository the finding's code is in, of `allowed`: where its code
/// locations or its error's stack trace are found, else the one named like the service, else
/// the only one. None when there is no telling.
async fn resolve_repository(
    code: &CodeTaskApiState,
    project_id: Uuid,
    request: &FindingRequest,
    service_name: &str,
    allowed: &[Repository],
) -> Option<Uuid> {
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
            ExceptionTrace::reported(request.stack_trace.as_deref()),
            service_name,
            &allowance,
        )
        .await
    {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::debug!("AI: could not tell which repository holds a finding's code: {error}");
            None
        }
    }
}

/// `buildContext`: what the task is given - a request the evidence was read in, as a Trace
/// context read now (left out when it cannot be read any more: its spans expired, or the person
/// may not read traces) - and what OneUptime found, as a note.
async fn build_context(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    request: &FindingRequest,
) -> Result<Vec<serde_json::Value>, DbError> {
    let builder = ContextBuilder {
        db: code.db(),
        props: person,
        project_id,
        telemetry: code.telemetry().map(|reads| &**reads),
        source_maps: Some(code.pool()),
    };
    let mut items = Vec::new();
    if let Some(trace_id) = request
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
                "AI: the trace {trace_id} of a finding could not be read for its fix; the note carries the evidence: {error}"
            ),
        }
    }
    let note = ContextInput::Note {
        text: slice_utf16(&request.note, MAX_NOTE_LENGTH).to_string(),
    };
    items.extend(builder.build(&[note]).await?);
    Ok(items)
}

/// `getSuggestion`: what a finding of the lane offers for "Fix with AI", decided by the gates
/// the create route enforces, in the same order. A finding the person may not read has nothing
/// to suggest.
pub(crate) async fn suggestion(
    code: &CodeTaskApiState,
    lane: &dyn RequestLane,
    person: &InteractionProps,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<TelemetryAiFixSuggestion, DbError> {
    if !is_ai_enabled(code.pool(), project_id).await? {
        return Ok(TelemetryAiFixSuggestion::none());
    }
    let Some((finding, request)) = read_finding(code, lane, person, project_id, insight_id).await?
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
    let resolved_id =
        resolve_repository(code, project_id, &request, finding.service_name(), &askable).await;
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

/// `createFixTask`: starts the fix a person asked for on a finding of the lane - a Code task in
/// the repository that holds its code, under their own permissions - and answers the task.
/// Every gate of [`suggestion`] is checked again; each refusal says which.
pub(crate) async fn create_fix_task(
    code: &CodeTaskApiState,
    lane: &dyn RequestLane,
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
    let Some((finding, request)) = read_finding(code, lane, person, project_id, insight_id).await?
    else {
        return Err(bad(lane.not_found_message()));
    };
    if finding.is_closed() {
        return Err(bad(REQUEST_FIX_INSIGHT_CLOSED_MESSAGE));
    }
    if finding.fix_ai_run_id.is_some() {
        return Err(bad(REQUEST_FIX_INSIGHT_HAS_FIX_MESSAGE));
    }
    if active_task_id_for_insight(code.pool(), project_id, finding.id)
        .await?
        .is_some()
    {
        return Err(bad(REQUEST_FIX_ALREADY_RUNNING_MESSAGE));
    }
    let askable = askable_repositories(code, person, project_id).await?;
    let chosen = match repository_id {
        Some(picked) => {
            if !askable.iter().any(|repository| repository.id == picked) {
                return Err(bad(REQUEST_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE));
            }
            Some(picked)
        }
        None if askable.is_empty() => None,
        None => {
            resolve_repository(code, project_id, &request, finding.service_name(), &askable).await
        }
    };
    let Some(repository) =
        chosen.and_then(|id| askable.iter().find(|repository| repository.id == id))
    else {
        return Err(bad(if askable.is_empty() {
            REQUEST_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE
        } else {
            REQUEST_FIX_PICK_REPOSITORY_MESSAGE
        }));
    };
    if let Some(blocker) = code
        .gate()
        .blocker(person, project_id, Some(repository), true)
        .await
    {
        return Err(DbError::BadData(blocker.message));
    }
    let context = build_context(code, person, project_id, &request).await?;
    let task_id = start_task(
        code,
        project_id,
        StartedTask {
            user_id: Some(user_id),
            repository_id: repository.id,
            message: &request.message,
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

/// `startOrSkip`: the fix OneUptime opens on its own for a finding of the lane, as its AI rules
/// decided (`work`) - a Code task in the repository that holds its code, of the ones the rules
/// allow, written as OneUptime's own (no person asked) with the rules' LLM provider. The task
/// about the finding already on its way is its fix. Skipped, to be looked at again on the next
/// scan, while the day's share is used up, no repository the rules allow is connected or holds
/// the code for certain, Code's gate says no, or the repository is at its cap.
pub(crate) async fn start_on_its_own(
    code: &CodeTaskApiState,
    lane: &dyn RequestLane,
    finding: &LaneFinding,
    project_id: Uuid,
    work: &TelemetryWork,
) -> Result<AutomaticFix, DbError> {
    let Some(request) = lane.request_of(finding, true) else {
        return Ok(AutomaticFix::Skipped(FixSkip::NoEvidence));
    };
    if let Some(skip) = daily_share_skip(code, project_id).await? {
        return Ok(AutomaticFix::Skipped(skip));
    }
    if let Some(on_its_way) = fix_on_its_way(code, project_id, finding).await? {
        return Ok(on_its_way);
    }
    if !has_allowed_repository(code, project_id, &work.repositories).await? {
        return Ok(AutomaticFix::Skipped(FixSkip::NoRepository));
    }
    let service_name = finding.service_name();
    let resolved = match code
        .fix_readiness()
        .resolve_for_run(
            project_id,
            ExceptionTrace::reported(request.stack_trace.as_deref()),
            (!service_name.is_empty()).then_some(service_name),
            &work.repositories,
        )
        .await
    {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::debug!("AI: could not tell which repository holds a finding's code: {error}");
            None
        }
    };
    let Some(repository_id) = resolved else {
        return Ok(AutomaticFix::Skipped(FixSkip::RepositoryNotFound));
    };
    let repository = match repository_to_fix_in(code, project_id, repository_id).await? {
        Ok(repository) => repository,
        Err(skip) => return Ok(AutomaticFix::Skipped(skip)),
    };
    let context = build_context(code, &InteractionProps::root(), project_id, &request).await?;
    let task_id = start_task(
        code,
        project_id,
        StartedTask {
            user_id: None,
            repository_id: repository.id,
            message: &request.message,
            context,
            ai_insight_id: Some(finding.id),
            holds_to: &[],
            base_branch: None,
            links: TurnLinks {
                llm_provider_id: work.llm_provider_id,
                ..TurnLinks::default()
            },
        },
    )
    .await?;
    Ok(AutomaticFix::Started(task_id))
}
