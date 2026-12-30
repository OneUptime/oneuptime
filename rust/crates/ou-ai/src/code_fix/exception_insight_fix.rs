//! The pull request for an exception problem OneUptime found (Node's `ExceptionInsightFix`),
//! asked for by a person on the finding - what a rule that asks before fixing leaves to them:
//!
//! - for a new or rising exception, the exception's own AI task, the one its AI Assistance page
//!   starts ([`super::exception_fix`]): a fix (`FixException`), or better handling
//!   (`ImproveExceptionHandling`) once the investigation found an expected error. So the
//!   exception's page shows it, Code lists it with the exception as what started it, and every
//!   guard of that path comes with it: one task per exception and recipe, one per root cause
//!   across exceptions whose messages differ only by their values, none for a resolved or
//!   archived exception. The person decides: no verdict and no frame of their own code are
//!   needed;
//! - for a service's missing stack traces, a request in Code, as Traces' missing tracing is:
//!   what to change is the service's, not one exception's.
//!
//! The suggestion ([`suggestion`]) is decided by the gates the create route
//! ([`create_fix_task`]) enforces, in the same order.
//!
//! OneUptime opens the same pull requests on its own when the Exceptions product's AI rules say
//! so ([`start_on_its_own`]): an exception's only once the investigation found a fault of the
//! code or an expected error, and only for an exception with a frame of the application's own
//! code that no one declined OneUptime AI's fixes of.

use ou_code_host::allowance::{CodeRepositoryAllowance, EVERY_CODE_REPOSITORY};
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::exception_fix::{ExceptionFixAsked, ExceptionToFix};
use super::on_its_way::Problem;
use super::subject_run::{has_connected_repository, is_ai_enabled};
use super::suggestion::Offer;
use super::telemetry_ai_fix::{
    active_task_id, active_task_id_for_insight, askable_repositories, in_progress_suggestion,
    link_insight, read_lane_finding, telemetry_ai_fix_offer, LaneFinding, TelemetryAiFixAsked,
    TelemetryAiFixBlocker, TelemetryAiFixOfferInput, TelemetryAiFixRepository,
    TelemetryAiFixSuggestion,
};
use super::telemetry_ai_routing::{
    daily_share_skip, fix_on_its_way, has_allowed_repository, pull_request_cap,
    repository_to_fix_in, AutomaticFix, FixSkip,
};
use crate::ai_rules::TelemetryWork;
use crate::code_task::access::{select_of, table, text_at, uuid_at, Repository};
use crate::code_task::context::{ContextBuilder, ContextInput, MAX_NOTE_LENGTH};
use crate::code_task::readiness::{ExceptionTrace, Readiness, ReadinessCheck};
use crate::code_task::{start_task, CodeTaskApiState, StartedTask, TurnLinks};
use crate::governance::AI_DISABLED_MESSAGE;
use crate::insight_scan::exception_text::{
    automatic_exception_fix_kind, person_exception_fix_kind, read_own_code, slice_utf16,
    ExceptionInsightKind,
};
use crate::insight_scan::stack_traces::{
    build_stack_trace_evidence_note, build_stack_trace_request_message, StackTraceEvidence,
};
use crate::telemetry_ai::lanes::TelemetryAiLane;

/// `EXCEPTION_FIX_INSIGHT_NOT_FOUND_MESSAGE`.
pub const EXCEPTION_FIX_INSIGHT_NOT_FOUND_MESSAGE: &str =
    "That finding is not one of this project's exception findings, or you cannot see it.";

/// `EXCEPTION_FIX_INSIGHT_CLOSED_MESSAGE`.
pub const EXCEPTION_FIX_INSIGHT_CLOSED_MESSAGE: &str =
    "That finding is closed. Reopen it to ask for a fix.";

/// `EXCEPTION_FIX_INSIGHT_HAS_FIX_MESSAGE`.
pub const EXCEPTION_FIX_INSIGHT_HAS_FIX_MESSAGE: &str =
    "A pull request was already asked for this finding. Follow it from the finding.";

/// `EXCEPTION_FIX_ALREADY_RUNNING_MESSAGE`.
pub const EXCEPTION_FIX_ALREADY_RUNNING_MESSAGE: &str =
    "OneUptime AI is already working on this. Follow it in Code.";

/// `EXCEPTION_FIX_EXCEPTION_CLOSED_MESSAGE`.
pub const EXCEPTION_FIX_EXCEPTION_CLOSED_MESSAGE: &str =
    "The exception is resolved or archived. Reopen it to ask for a fix.";

/// `EXCEPTION_FIX_PICK_REPOSITORY_MESSAGE`.
pub const EXCEPTION_FIX_PICK_REPOSITORY_MESSAGE: &str = "Pick the repository that holds this code.";

/// `EXCEPTION_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE`.
pub const EXCEPTION_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE: &str =
    "That repository is not connected, or you cannot ask AI to work in it.";

/// The exception's own AI tasks a finding's fix may be (`EXCEPTION_FIX_TASK_TYPES`).
const EXCEPTION_FIX_TASK_TYPES: [CodeFixTaskType; 2] = [
    CodeFixTaskType::FixException,
    CodeFixTaskType::ImproveExceptionHandling,
];

fn bad(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

/// An exception finding the person may read, of this project, and what it is about; none when
/// there is none they may read.
async fn read_finding(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<Option<(LaneFinding, ExceptionInsightKind)>, DbError> {
    let insight_types = TelemetryAiLane::Exception.definition().insight_types;
    let finding = read_lane_finding(code, person, project_id, insight_id, insight_types).await?;
    Ok(finding.and_then(|finding| {
        let kind = ExceptionInsightKind::of_insight_type(&finding.insight_type)?;
        Some((finding, kind))
    }))
}

/// `getStackTraceEvidence`: a service's missing stack traces, when the finding holds them.
pub(crate) fn stack_trace_evidence(finding: &LaneFinding) -> Option<StackTraceEvidence> {
    if ExceptionInsightKind::of_insight_type(&finding.insight_type)
        != Some(ExceptionInsightKind::MissingStackTrace)
    {
        return None;
    }
    StackTraceEvidence::from_json(finding.evidence.get("exceptionStackTrace")?)
}

/// `readException`: the exception a new or rising exception finding is about, when the person
/// may read it - with what decides whether it can be fixed, and where its code is. A table the
/// person may not read at all names nothing.
pub(crate) async fn read_exception(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    exception_id: Uuid,
) -> Option<ExceptionToFix> {
    let query = Map::from_iter([
        ("_id".to_string(), json!(exception_id.to_string())),
        ("projectId".to_string(), json!(project_id.to_string())),
    ]);
    let found = code
        .db()
        .find_by(
            table("TelemetryException").ok()?,
            query,
            Some(&select_of(&[
                "_id",
                "message",
                "exceptionType",
                "primaryEntityId",
                "isResolved",
                "isArchived",
                "stackTrace",
                "firstSeenInRelease",
                "lastSeenInRelease",
                "aiFixDeclinedAt",
            ])),
            None,
            0,
            1,
            person,
            false,
        )
        .await
        .ok()?;
    let row = found.rows.first()?;
    let is_set = |column: &str| row.get(column).and_then(Value::as_bool).unwrap_or(false);
    Some(ExceptionToFix {
        id: uuid_at(row, "_id")?,
        project_id,
        message: text_at(row, "message").unwrap_or_default(),
        exception_type: text_at(row, "exceptionType").unwrap_or_default(),
        stack_trace: text_at(row, "stackTrace"),
        service_id: uuid_at(row, "primaryEntityId"),
        first_seen_in_release: text_at(row, "firstSeenInRelease"),
        last_seen_in_release: text_at(row, "lastSeenInRelease"),
        is_resolved: is_set("isResolved"),
        is_archived: is_set("isArchived"),
        is_fix_declined: row
            .get("aiFixDeclinedAt")
            .is_some_and(|declined| !declined.is_null()),
    })
}

/// The trace an exception's repository resolves by, its finding's service standing in when the
/// exception names none (`exception.primaryEntityId || insight.telemetryServiceId`).
fn trace_of<'a>(exception: &'a ExceptionToFix, finding: &LaneFinding) -> ExceptionTrace<'a> {
    ExceptionTrace {
        service_id: exception.service_id.or(finding.telemetry_service_id),
        ..exception.trace()
    }
}

/// A readiness check about the repository, which the finding's strip asks itself
/// (`isRepositoryCheck`).
fn is_repository_check(check: &ReadinessCheck) -> bool {
    matches!(check.id, "repositoryResolved" | "repositoryConnected")
}

/// `getReadinessBlocker`: what stands between a new or rising exception and its pull request,
/// from the exception's own readiness (Fix with AI on its page asks the same) - its first check
/// that fails, but for those about the repository, in Code's words.
pub(crate) fn readiness_blocker(readiness: &Readiness) -> Option<TelemetryAiFixBlocker> {
    let failed = readiness
        .checks
        .iter()
        .filter(|check| !is_repository_check(check))
        .find(|check| !check.ok)?;
    let message = if failed.detail.is_empty() {
        failed.title.clone()
    } else {
        failed.detail.clone()
    };
    let blocker = |kind: &str, runner_name: Option<String>| TelemetryAiFixBlocker {
        kind: kind.to_string(),
        message: message.clone(),
        runner_name,
        repository_id: None,
    };
    Some(match failed.id {
        "llmProvider" => blocker("NoLlmProvider", None),
        // Code's own blocker when the check says which it is (a Runner the repository picks
        // that is not online, global Runners that take no AI code fixes); no global Runner
        // online otherwise.
        "agentAvailable" => match failed
            .blocker
            .as_ref()
            .and_then(|found| Some((found.get("type")?.as_str()?, found)))
        {
            Some((kind, found)) => blocker(
                kind,
                found
                    .get("runnerName")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .map(str::to_string),
            ),
            None => blocker("NoAgent", None),
        },
        _ => blocker("RepositoryNotConnected", None),
    })
}

/// The repositories `askable` names, as an allowance a resolution keeps to.
fn allowance_of(askable: &[Repository]) -> CodeRepositoryAllowance {
    CodeRepositoryAllowance {
        is_every_repository: false,
        repository_ids: askable
            .iter()
            .map(|repository| repository.id.to_string().to_lowercase())
            .collect(),
    }
}

/// `resolveServiceRepository`: the repository a service's code is in, of the ones allowed - the
/// one named like the service, else the only one. None when there is no telling.
async fn resolve_service_repository(
    code: &CodeTaskApiState,
    project_id: Uuid,
    service_name: &str,
    allowance: &CodeRepositoryAllowance,
) -> Option<Uuid> {
    let service_name = (!service_name.is_empty()).then_some(service_name);
    match code
        .fix_readiness()
        .resolve_for_run(
            project_id,
            ExceptionTrace::default(),
            service_name,
            allowance,
        )
        .await
    {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::debug!("AI: could not tell which repository holds a service's code: {error}");
            None
        }
    }
}

/// `buildStackTraceContext`: what a missing-stack-trace task is given - the loudest of the
/// exceptions as OneUptime keeps it, read now (left out when it cannot be read any more, or the
/// person may not read it) - and what OneUptime found, as a note.
async fn build_stack_trace_context(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    evidence: &StackTraceEvidence,
) -> Result<Vec<Value>, DbError> {
    let builder = ContextBuilder {
        db: code.db(),
        props: person,
        project_id,
        telemetry: code.telemetry().map(|reads| &**reads),
        source_maps: Some(code.pool()),
    };
    let mut items = Vec::new();
    let loudest = evidence
        .exceptions
        .first()
        .and_then(|group| Uuid::parse_str(&group.telemetry_exception_id).ok());
    if let Some(loudest) = loudest {
        let exception = ContextInput::Record {
            kind: "Exception",
            id: loudest,
        };
        match builder.build(&[exception]).await {
            Ok(built) => items.extend(built),
            Err(error) => tracing::debug!(
                "AI: the exception {loudest} of a missing-stack-trace finding could not be read for its fix; the note carries the evidence: {error}"
            ),
        }
    }
    let note = build_stack_trace_evidence_note(evidence);
    let note = ContextInput::Note {
        text: slice_utf16(&note, MAX_NOTE_LENGTH).to_string(),
    };
    items.extend(builder.build(&[note]).await?);
    Ok(items)
}

/// `getSuggestion`: what Fix with AI offers on an exception finding, decided by the gates the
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
    let Some((finding, kind)) = read_finding(code, person, project_id, insight_id).await? else {
        return Ok(TelemetryAiFixSuggestion::none());
    };
    if finding.fix_ai_run_id.is_some() || finding.is_closed() {
        return Ok(TelemetryAiFixSuggestion::none());
    }
    if let Some(task_id) = active_task_id_for_insight(code.pool(), project_id, insight_id).await? {
        // Read as its task's own page reads it, for the person.
        return in_progress_suggestion(code.pool(), project_id, task_id, person).await;
    }
    match kind {
        ExceptionInsightKind::MissingStackTrace => {
            stack_trace_suggestion(code, person, project_id, &finding).await
        }
        ExceptionInsightKind::New | ExceptionInsightKind::Rising => {
            exception_suggestion(code, person, project_id, &finding).await
        }
    }
}

/// The SetUp offer of a project with no repository connected.
fn connect_a_repository() -> TelemetryAiFixSuggestion {
    TelemetryAiFixSuggestion::of_offer(telemetry_ai_fix_offer(TelemetryAiFixOfferInput {
        is_ai_enabled: true,
        is_fixable: true,
        has_active_fix: false,
        has_connected_repository: false,
        blocker: None,
    }))
}

/// A new or rising exception's offer (`getExceptionSuggestion`).
async fn exception_suggestion(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    finding: &LaneFinding,
) -> Result<TelemetryAiFixSuggestion, DbError> {
    let Some(exception_id) = finding.telemetry_exception_id else {
        return Ok(TelemetryAiFixSuggestion::none());
    };
    let Some(exception) = read_exception(code, person, project_id, exception_id).await else {
        return Ok(TelemetryAiFixSuggestion::none());
    };
    if exception.is_resolved || exception.is_archived {
        return Ok(TelemetryAiFixSuggestion::none());
    }
    // One the person (or OneUptime) started on the exception's own page.
    let problem = Problem::of_exception(exception_id, &EXCEPTION_FIX_TASK_TYPES);
    if let Some(task_id) = active_task_id(code.pool(), project_id, &problem).await? {
        return in_progress_suggestion(code.pool(), project_id, task_id, person).await;
    }
    let recipe = person_exception_fix_kind(finding.classification.as_deref())
        .task_type()
        .as_str();
    if !has_connected_repository(code.db(), code.pool(), project_id, None).await? {
        return Ok(connect_a_repository());
    }
    // The exception page's own checklist: a provider, the code, a Runner.
    let readiness = code.fix_readiness();
    let checks = readiness
        .exception_readiness(project_id, exception.trace())
        .await?;
    if let Some(blocker) = readiness_blocker(&checks) {
        return Ok(TelemetryAiFixSuggestion {
            offer: Offer::SetUp,
            blocker: Some(blocker),
            ..TelemetryAiFixSuggestion::none()
        });
    }
    let service_name = (!finding.service_name().is_empty()).then_some(finding.service_name());
    let resolved = readiness
        .resolve_for_run(
            project_id,
            trace_of(&exception, finding),
            service_name,
            &EVERY_CODE_REPOSITORY,
        )
        .await?;
    if let Some(resolved) = resolved {
        let names = readiness
            .resolvable(project_id)
            .await?
            .into_iter()
            .find(|repository| repository.id == resolved);
        if let Some(repository) = names {
            return Ok(TelemetryAiFixSuggestion {
                offer: Offer::Act,
                repository: Some(TelemetryAiFixRepository {
                    id: repository.id,
                    name: format!(
                        "{}/{}",
                        repository.organization_name, repository.repository_name
                    ),
                }),
                recipe: Some(recipe),
                ..TelemetryAiFixSuggestion::none()
            });
        }
    }
    // Connected, but none could be told to hold the code: the person picks.
    let askable = askable_repositories(code, person, project_id).await?;
    if askable.is_empty() {
        return Ok(TelemetryAiFixSuggestion::none());
    }
    Ok(TelemetryAiFixSuggestion {
        offer: Offer::Act,
        repositories: askable.iter().map(TelemetryAiFixRepository::of).collect(),
        recipe: Some(recipe),
        ..TelemetryAiFixSuggestion::none()
    })
}

/// A service's missing stack traces' offer (`getStackTraceSuggestion`).
async fn stack_trace_suggestion(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    finding: &LaneFinding,
) -> Result<TelemetryAiFixSuggestion, DbError> {
    if stack_trace_evidence(finding).is_none() {
        return Ok(TelemetryAiFixSuggestion::none());
    }
    let askable = askable_repositories(code, person, project_id).await?;
    let Some(first) = askable.first() else {
        if has_connected_repository(code.db(), code.pool(), project_id, None).await? {
            return Ok(TelemetryAiFixSuggestion::none());
        }
        return Ok(connect_a_repository());
    };
    let resolved_id = resolve_service_repository(
        code,
        project_id,
        finding.service_name(),
        &allowance_of(&askable),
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
            recipe: Some(CodeFixTaskType::CodeRequest.as_str()),
        }),
    }
}

/// `createFixTask`: starts the fix a person asked for on an exception finding, under their own
/// permissions - the exception's own AI task, or a request in Code for a service's missing
/// stack traces - and answers the task. Every gate of [`suggestion`] is checked again; each
/// refusal says which.
pub async fn create_fix_task(
    code: &CodeTaskApiState,
    asked: TelemetryAiFixAsked<'_>,
) -> Result<Uuid, DbError> {
    let project_id = asked.project_id;
    let person = asked.person;
    // The project's one AI switch, before anything else is read.
    if !is_ai_enabled(code.pool(), project_id).await? {
        return Err(bad(AI_DISABLED_MESSAGE));
    }
    let Some((finding, kind)) = read_finding(code, person, project_id, asked.insight_id).await?
    else {
        return Err(bad(EXCEPTION_FIX_INSIGHT_NOT_FOUND_MESSAGE));
    };
    if finding.is_closed() {
        return Err(bad(EXCEPTION_FIX_INSIGHT_CLOSED_MESSAGE));
    }
    if finding.fix_ai_run_id.is_some() {
        return Err(bad(EXCEPTION_FIX_INSIGHT_HAS_FIX_MESSAGE));
    }
    if active_task_id_for_insight(code.pool(), project_id, finding.id)
        .await?
        .is_some()
    {
        return Err(bad(EXCEPTION_FIX_ALREADY_RUNNING_MESSAGE));
    }
    let askable = askable_repositories(code, person, project_id).await?;
    if let Some(picked) = asked.repository_id {
        if !askable.iter().any(|repository| repository.id == picked) {
            return Err(bad(EXCEPTION_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE));
        }
    }
    let task_id = match kind {
        ExceptionInsightKind::MissingStackTrace => {
            create_stack_trace_task(code, &asked, &finding, &askable).await?
        }
        ExceptionInsightKind::New | ExceptionInsightKind::Rising => {
            create_exception_task(code, &asked, &finding).await?
        }
    };
    link_insight(code.pool(), project_id, finding.id, task_id).await?;
    Ok(task_id)
}

/// A person's fix of a new or rising exception: its own AI task, as its page starts it - the
/// exception read under their permissions again, with its readiness, the day's fix budget and
/// the tasks already on their way. A person's ask clears a pull request a person closed before
/// (`createExceptionTask`).
async fn create_exception_task(
    code: &CodeTaskApiState,
    asked: &TelemetryAiFixAsked<'_>,
    finding: &LaneFinding,
) -> Result<Uuid, DbError> {
    let Some(exception_id) = finding.telemetry_exception_id else {
        return Err(bad(EXCEPTION_FIX_INSIGHT_NOT_FOUND_MESSAGE));
    };
    let Some(exception) = read_exception(code, asked.person, asked.project_id, exception_id).await
    else {
        return Err(bad(EXCEPTION_FIX_INSIGHT_NOT_FOUND_MESSAGE));
    };
    if exception.is_resolved || exception.is_archived {
        return Err(bad(EXCEPTION_FIX_EXCEPTION_CLOSED_MESSAGE));
    }
    let fixes = code.exception_fixes().ok_or_else(|| {
        DbError::Database("This server starts no exception's own AI task.".to_string())
    })?;
    let task_type = person_exception_fix_kind(finding.classification.as_deref()).task_type();
    fixes
        .start_asked(
            asked.person,
            &exception,
            task_type,
            ExceptionFixAsked {
                ai_insight_id: Some(finding.id),
                repository_id: asked.repository_id,
                ..ExceptionFixAsked::default()
            },
        )
        .await
}

/// A person's fix of a service's missing stack traces: a request in Code
/// (`createStackTraceTask`).
async fn create_stack_trace_task(
    code: &CodeTaskApiState,
    asked: &TelemetryAiFixAsked<'_>,
    finding: &LaneFinding,
    askable: &[Repository],
) -> Result<Uuid, DbError> {
    let Some(evidence) = stack_trace_evidence(finding) else {
        return Err(bad(EXCEPTION_FIX_INSIGHT_NOT_FOUND_MESSAGE));
    };
    let chosen = match asked.repository_id {
        Some(picked) => Some(picked),
        None if askable.is_empty() => None,
        None => {
            resolve_service_repository(
                code,
                asked.project_id,
                finding.service_name(),
                &allowance_of(askable),
            )
            .await
        }
    };
    let Some(repository) =
        chosen.and_then(|id| askable.iter().find(|repository| repository.id == id))
    else {
        return Err(bad(if askable.is_empty() {
            EXCEPTION_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE
        } else {
            EXCEPTION_FIX_PICK_REPOSITORY_MESSAGE
        }));
    };
    if let Some(blocker) = code
        .gate()
        .blocker(asked.person, asked.project_id, Some(repository), true)
        .await
    {
        return Err(DbError::BadData(blocker.message));
    }
    let message = build_stack_trace_request_message(&evidence, finding.service_name(), false);
    let context =
        build_stack_trace_context(code, asked.person, asked.project_id, &evidence).await?;
    start_task(
        code,
        asked.project_id,
        StartedTask {
            user_id: Some(asked.user_id),
            repository_id: repository.id,
            message: &message,
            context,
            ai_insight_id: Some(finding.id),
            holds_to: &[],
            base_branch: None,
            links: TurnLinks::default(),
        },
    )
    .await
}

/// `startOrSkip`: the pull request OneUptime opens on its own for an exception finding, as the
/// Exceptions product's AI rules decided (`work`) - the exception's own AI task for a new or
/// rising exception, a request in Code for a service's missing stack traces - written as
/// OneUptime's own, with the rules' LLM provider. The task about the finding already on its way
/// is its fix. Skipped, to be looked at again on the next scan, while the day's share is used
/// up or a gate of the fix says not yet.
pub(crate) async fn start_on_its_own(
    code: &CodeTaskApiState,
    finding: &LaneFinding,
    project_id: Uuid,
    work: &TelemetryWork,
) -> Result<AutomaticFix, DbError> {
    let Some(kind) = ExceptionInsightKind::of_insight_type(&finding.insight_type) else {
        return Ok(AutomaticFix::Skipped(FixSkip::NoEvidence));
    };
    if let Some(skip) = daily_share_skip(code, project_id).await? {
        return Ok(AutomaticFix::Skipped(skip));
    }
    if let Some(on_its_way) = fix_on_its_way(code, project_id, finding).await? {
        return Ok(on_its_way);
    }
    match kind {
        ExceptionInsightKind::MissingStackTrace => {
            start_stack_trace_fix(code, finding, project_id, work).await
        }
        ExceptionInsightKind::New | ExceptionInsightKind::Rising => {
            start_exception_fix(code, finding, project_id, work).await
        }
    }
}

/// `startExceptionFix`: a new or rising exception's own AI task, by the investigation's
/// verdict, in the repository its code is in of those the rules allow - every gate of the
/// exception's own tasks checked again as it is made. As OneUptime: no person asked, so a pull
/// request a person closed unmerged keeps the exception's fixes paused.
async fn start_exception_fix(
    code: &CodeTaskApiState,
    finding: &LaneFinding,
    project_id: Uuid,
    work: &TelemetryWork,
) -> Result<AutomaticFix, DbError> {
    let skipped = |skip: FixSkip| Ok(AutomaticFix::Skipped(skip));
    let Some(exception_id) = finding.telemetry_exception_id else {
        return skipped(FixSkip::NoEvidence);
    };
    let root = InteractionProps::root();
    let Some(exception) = read_exception(code, &root, project_id, exception_id).await else {
        return skipped(FixSkip::ExceptionClosed);
    };
    if exception.is_resolved || exception.is_archived {
        return skipped(FixSkip::ExceptionClosed);
    }
    if exception.is_fix_declined {
        return skipped(FixSkip::Declined);
    }
    let Some(fix_kind) = automatic_exception_fix_kind(finding.classification.as_deref()) else {
        return skipped(FixSkip::NoVerdict);
    };
    if read_own_code(exception.stack_trace.as_deref())
        .own_code_frames
        .is_empty()
    {
        return skipped(FixSkip::NotOwnCode);
    }
    if !has_allowed_repository(code, project_id, &work.repositories).await? {
        return skipped(FixSkip::NoRepository);
    }
    let service_name = finding.service_name();
    let resolved = match code
        .fix_readiness()
        .resolve_for_run(
            project_id,
            trace_of(&exception, finding),
            (!service_name.is_empty()).then_some(service_name),
            &work.repositories,
        )
        .await
    {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::debug!(
                "AI: could not tell which repository holds an exception's code: {error}"
            );
            None
        }
    };
    let Some(repository_id) = resolved else {
        return skipped(FixSkip::RepositoryNotFound);
    };
    match pull_request_cap(code.pool(), repository_id).await? {
        None => return skipped(FixSkip::NoRepository),
        Some(false) => return skipped(FixSkip::AtPullRequestCap),
        Some(true) => {}
    }
    let Some(fixes) = code.exception_fixes() else {
        return skipped(FixSkip::Refused(
            "this server does not start an exception's own AI tasks".to_string(),
        ));
    };
    let started = fixes
        .start_asked(
            &root,
            &exception,
            fix_kind.task_type(),
            ExceptionFixAsked {
                ai_insight_id: Some(finding.id),
                repository_id: Some(repository_id),
                llm_provider_id: work.llm_provider_id,
                ai_rule_ids: &work.fixing_rule_ids,
            },
        )
        .await;
    match started {
        Ok(task_id) => Ok(AutomaticFix::Started(task_id)),
        // The exception's own gates said no - its readiness (a provider, a Runner online), a
        // task for it or for an exception like it already on its way: looked at again.
        Err(DbError::BadData(message) | DbError::NotAuthorized(message)) => {
            skipped(FixSkip::Refused(message))
        }
        Err(error) => Err(error),
    }
}

/// `startStackTraceFix`: a service's missing stack traces, as a request in Code in the
/// repository named like the service, of those the rules allow.
async fn start_stack_trace_fix(
    code: &CodeTaskApiState,
    finding: &LaneFinding,
    project_id: Uuid,
    work: &TelemetryWork,
) -> Result<AutomaticFix, DbError> {
    let Some(evidence) = stack_trace_evidence(finding) else {
        return Ok(AutomaticFix::Skipped(FixSkip::NoEvidence));
    };
    if !has_allowed_repository(code, project_id, &work.repositories).await? {
        return Ok(AutomaticFix::Skipped(FixSkip::NoRepository));
    }
    let Some(repository_id) =
        resolve_service_repository(code, project_id, finding.service_name(), &work.repositories)
            .await
    else {
        return Ok(AutomaticFix::Skipped(FixSkip::RepositoryNotFound));
    };
    let repository = match repository_to_fix_in(code, project_id, repository_id).await? {
        Ok(repository) => repository,
        Err(skip) => return Ok(AutomaticFix::Skipped(skip)),
    };
    let root = InteractionProps::root();
    let context = build_stack_trace_context(code, &root, project_id, &evidence).await?;
    let message = build_stack_trace_request_message(&evidence, finding.service_name(), true);
    let task_id = start_task(
        code,
        project_id,
        StartedTask {
            user_id: None,
            repository_id: repository.id,
            message: &message,
            context,
            ai_insight_id: Some(finding.id),
            holds_to: &[],
            base_branch: None,
            links: TurnLinks::of_rules(work.llm_provider_id, &work.fixing_rule_ids),
        },
    )
    .await?;
    Ok(AutomaticFix::Started(task_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(id: &'static str, ok: bool, detail: &str) -> ReadinessCheck {
        ReadinessCheck {
            id,
            ok,
            title: format!("{id} title"),
            detail: detail.to_string(),
            blocker: None,
        }
    }

    #[test]
    fn the_first_failing_check_but_the_repositorys_is_what_stands_in_the_way() {
        let ready = Readiness {
            checks: vec![
                check("llmProvider", true, ""),
                check("repositoryResolved", false, "no repository"),
                check("agentAvailable", true, ""),
            ],
        };
        // The repository check is the strip's own: it asks it itself.
        assert_eq!(readiness_blocker(&ready), None);

        let no_provider = Readiness {
            checks: vec![
                check("llmProvider", false, "add a provider"),
                check("agentAvailable", false, "no runner"),
            ],
        };
        let blocker = readiness_blocker(&no_provider);
        assert_eq!(
            blocker
                .as_ref()
                .map(|blocker| (blocker.kind.as_str(), blocker.message.as_str())),
            Some(("NoLlmProvider", "add a provider"))
        );

        // A failing agent check says which of Code's blockers it is, with its Runner; else no
        // Runner is online. A check with no detail says its title.
        let mut offline = check("agentAvailable", false, "");
        offline.blocker = Some(json!({ "type": "RunnerOffline", "runnerName": "eu-1" }));
        let blocker = readiness_blocker(&Readiness {
            checks: vec![check("llmProvider", true, ""), offline],
        });
        assert_eq!(
            blocker.map(|blocker| (blocker.kind, blocker.message, blocker.runner_name)),
            Some((
                "RunnerOffline".to_string(),
                "agentAvailable title".to_string(),
                Some("eu-1".to_string())
            ))
        );
        let blocker = readiness_blocker(&Readiness {
            checks: vec![check("agentAvailable", false, "nothing online")],
        });
        assert_eq!(
            blocker.map(|blocker| blocker.kind),
            Some("NoAgent".to_string())
        );
    }

    #[test]
    fn a_missing_stack_trace_finding_holds_its_evidence_under_its_own_key() {
        let finding = |insight_type: &str, evidence: Value| LaneFinding {
            id: Uuid::nil(),
            insight_type: insight_type.to_string(),
            status: Some("ActionRequired".to_string()),
            service_name: None,
            telemetry_service_id: None,
            telemetry_exception_id: None,
            evidence,
            fix_ai_run_id: None,
            classification: None,
        };
        let evidence = json!({ "exceptionStackTrace": {
            "serviceId": "svc", "windowStartTime": "a", "windowEndTime": "b", "exceptions": [],
            "exceptionCount": 2, "occurrenceCount": 40, "withStackTraceCount": 0,
        } });
        assert!(
            stack_trace_evidence(&finding("ExceptionMissingStackTrace", evidence.clone()))
                .is_some_and(|read| read.exception_count == 2 && read.occurrence_count == 40)
        );
        assert_eq!(
            stack_trace_evidence(&finding("NewException", evidence)),
            None
        );
        assert_eq!(
            stack_trace_evidence(&finding("ExceptionMissingStackTrace", json!({}))),
            None
        );
    }
}

#[cfg(test)]
#[path = "exception_insight_fix_tests.rs"]
mod coverage_tests;
