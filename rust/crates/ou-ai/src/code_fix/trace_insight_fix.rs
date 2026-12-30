//! The pull request for a problem OneUptime found in a service's traces (Node's
//! `TraceInsightFix`), asked for by a person on the finding: a Code request that makes a slow
//! operation faster, fixes a failing one, or adds the tracing an operation or a service lacks
//! ([`crate::insight_scan::trace_insight`]), with the request it was read from as a Trace
//! context and the deterministic findings, the error and the code locations as a note. The
//! planner is every request lane's ([`super::request_insight_fix`]).

use ou_db_pg::{DbError, InteractionProps};
use uuid::Uuid;

use super::request_insight_fix::{self, FindingRequest, RequestLane};
use super::telemetry_ai_fix::{LaneFinding, TelemetryAiFixAsked, TelemetryAiFixSuggestion};
use crate::code_task::CodeTaskApiState;
use crate::insight_scan::trace_insight::{
    build_trace_fix_evidence_note, build_trace_fix_request_message, trace_insight_stack_trace,
    TraceInsightEvidence,
};
use crate::telemetry_ai::lanes::TelemetryAiLane;

pub use super::request_insight_fix::{
    REQUEST_FIX_ALREADY_RUNNING_MESSAGE as TRACE_FIX_ALREADY_RUNNING_MESSAGE,
    REQUEST_FIX_INSIGHT_CLOSED_MESSAGE as TRACE_FIX_INSIGHT_CLOSED_MESSAGE,
    REQUEST_FIX_INSIGHT_HAS_FIX_MESSAGE as TRACE_FIX_INSIGHT_HAS_FIX_MESSAGE,
    REQUEST_FIX_PICK_REPOSITORY_MESSAGE as TRACE_FIX_PICK_REPOSITORY_MESSAGE,
    REQUEST_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE as TRACE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE,
};

/// `TRACE_FIX_INSIGHT_NOT_FOUND_MESSAGE`.
pub const TRACE_FIX_INSIGHT_NOT_FOUND_MESSAGE: &str =
    "That finding is not one of this project's trace findings, or you cannot see it.";

/// `getEvidence`: the trace evidence of a finding of the Traces lane, when it holds any to fix
/// by.
pub(crate) fn trace_evidence(finding: &LaneFinding) -> Option<TraceInsightEvidence> {
    let insight_types = TelemetryAiLane::Trace.definition().insight_types;
    if !insight_types.contains(&finding.insight_type.as_str()) {
        return None;
    }
    TraceInsightEvidence::from_json(finding.evidence.get("trace")?)
}

/// The Traces lane's findings, as their Code requests read them.
#[derive(Debug, Clone, Copy, Default)]
pub struct TraceRequests;

impl RequestLane for TraceRequests {
    fn lane(&self) -> TelemetryAiLane {
        TelemetryAiLane::Trace
    }

    fn not_found_message(&self) -> &'static str {
        TRACE_FIX_INSIGHT_NOT_FOUND_MESSAGE
    }

    fn request_of(
        &self,
        finding: &LaneFinding,
        is_started_by_oneuptime: bool,
    ) -> Option<FindingRequest> {
        let evidence = trace_evidence(finding)?;
        Some(FindingRequest {
            message: build_trace_fix_request_message(
                &evidence,
                finding.service_name(),
                is_started_by_oneuptime,
            ),
            note: build_trace_fix_evidence_note(&evidence),
            stack_trace: trace_insight_stack_trace(&evidence),
            sample_trace_id: evidence.sample_trace_id.clone(),
        })
    }
}

/// `getSuggestion` of a trace finding.
pub async fn suggestion(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<TelemetryAiFixSuggestion, DbError> {
    request_insight_fix::suggestion(code, &TraceRequests, person, project_id, insight_id).await
}

/// `createFixTask` of a trace finding.
pub async fn create_fix_task(
    code: &CodeTaskApiState,
    asked: TelemetryAiFixAsked<'_>,
) -> Result<Uuid, DbError> {
    request_insight_fix::create_fix_task(code, &TraceRequests, asked).await
}
