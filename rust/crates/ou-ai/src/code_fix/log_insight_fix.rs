//! The pull request for a problem OneUptime found in a service's logs (Node's `LogInsightFix`),
//! asked for by a person on the finding: a Code request that fixes what makes the code log an
//! error, adds the logging a service lacks (a failure it does not log, logs with no trace
//! context), or logs a noisy line less ([`crate::insight_scan::log_insight`]). The task gets a
//! request the finding was read in as a Trace context, and what OneUptime found as a note: the
//! message's pattern, never a log line as it was logged, the counts and where the code logged
//! it. The planner is every request lane's ([`super::request_insight_fix`]).

use ou_db_pg::{DbError, InteractionProps};
use uuid::Uuid;

use super::request_insight_fix::{self, FindingRequest, RequestLane};
use super::telemetry_ai_fix::{LaneFinding, TelemetryAiFixAsked, TelemetryAiFixSuggestion};
use crate::code_task::CodeTaskApiState;
use crate::insight_scan::log_insight::{
    build_log_fix_evidence_note, build_log_fix_request_message, log_insight_stack_trace,
    LogInsightEvidence,
};
use crate::telemetry_ai::lanes::TelemetryAiLane;

/// `LOG_FIX_INSIGHT_NOT_FOUND_MESSAGE`.
pub const LOG_FIX_INSIGHT_NOT_FOUND_MESSAGE: &str =
    "That finding is not one of this project's log findings, or you cannot see it.";

/// `getEvidence`: the log evidence of a finding of the Logs lane, when it holds any to fix by.
pub(crate) fn log_evidence(finding: &LaneFinding) -> Option<LogInsightEvidence> {
    let insight_types = TelemetryAiLane::Log.definition().insight_types;
    if !insight_types.contains(&finding.insight_type.as_str()) {
        return None;
    }
    LogInsightEvidence::from_json(finding.evidence.get("log")?)
}

/// The Logs lane's findings, as their Code requests read them.
#[derive(Debug, Clone, Copy, Default)]
pub struct LogRequests;

impl RequestLane for LogRequests {
    fn lane(&self) -> TelemetryAiLane {
        TelemetryAiLane::Log
    }

    fn not_found_message(&self) -> &'static str {
        LOG_FIX_INSIGHT_NOT_FOUND_MESSAGE
    }

    fn request_of(
        &self,
        finding: &LaneFinding,
        is_started_by_oneuptime: bool,
    ) -> Option<FindingRequest> {
        let evidence = log_evidence(finding)?;
        Some(FindingRequest {
            message: build_log_fix_request_message(
                &evidence,
                finding.service_name(),
                is_started_by_oneuptime,
            ),
            note: build_log_fix_evidence_note(&evidence),
            stack_trace: log_insight_stack_trace(&evidence),
            // `getSampleTraceId`: its failed request, or one that logged it.
            sample_trace_id: evidence.trace_id().map(str::to_string),
        })
    }
}

/// `getSuggestion` of a log finding.
pub async fn suggestion(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<TelemetryAiFixSuggestion, DbError> {
    request_insight_fix::suggestion(code, &LogRequests, person, project_id, insight_id).await
}

/// `createFixTask` of a log finding.
pub async fn create_fix_task(
    code: &CodeTaskApiState,
    asked: TelemetryAiFixAsked<'_>,
) -> Result<Uuid, DbError> {
    request_insight_fix::create_fix_task(code, &LogRequests, asked).await
}
