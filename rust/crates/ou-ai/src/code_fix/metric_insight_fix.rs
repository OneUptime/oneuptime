//! The pull request for a problem OneUptime found in a service's metrics (Node's
//! `MetricInsightFix`), asked for by a person on the finding: a Code request that stops recording
//! a value with too many values on a metric (or takes the ids out of its names), gives a
//! histogram buckets that fit its values, or adds the metrics a busy service does not send
//! ([`crate::insight_scan::metric_insight`]). The task gets what OneUptime found as a note - the
//! metric, the attribute and what its values look like, the buckets, the busiest operations -
//! so it keeps its evidence whatever happens to the data points. A metric names no file, so the
//! repository is the one named like the service, else the only one there is; a person picks one
//! when neither tells. The planner is every request lane's ([`super::request_insight_fix`]).

use ou_db_pg::{DbError, InteractionProps};
use uuid::Uuid;

use super::request_insight_fix::{self, FindingRequest, RequestLane};
use super::telemetry_ai_fix::{LaneFinding, TelemetryAiFixAsked, TelemetryAiFixSuggestion};
use crate::code_task::CodeTaskApiState;
use crate::insight_scan::metric_insight::{
    build_metric_fix_evidence_note, build_metric_fix_request_message, MetricInsightEvidence,
};
use crate::telemetry_ai::lanes::TelemetryAiLane;

/// `METRIC_FIX_INSIGHT_NOT_FOUND_MESSAGE`.
pub const METRIC_FIX_INSIGHT_NOT_FOUND_MESSAGE: &str =
    "That finding is not one of this project's metric findings, or you cannot see it.";

/// `getEvidence`: the metric evidence of a finding of the Metrics lane, when it holds any to fix
/// by - a kind of finding and the service it is of.
pub(crate) fn metric_evidence(finding: &LaneFinding) -> Option<MetricInsightEvidence> {
    let insight_types = TelemetryAiLane::Metric.definition().insight_types;
    if !insight_types.contains(&finding.insight_type.as_str()) {
        return None;
    }
    MetricInsightEvidence::from_json(finding.evidence.get("metric")?)
}

/// The Metrics lane's findings, as their Code requests read them.
#[derive(Debug, Clone, Copy, Default)]
pub struct MetricRequests;

impl RequestLane for MetricRequests {
    fn lane(&self) -> TelemetryAiLane {
        TelemetryAiLane::Metric
    }

    fn not_found_message(&self) -> &'static str {
        METRIC_FIX_INSIGHT_NOT_FOUND_MESSAGE
    }

    fn request_of(
        &self,
        finding: &LaneFinding,
        is_started_by_oneuptime: bool,
    ) -> Option<FindingRequest> {
        let evidence = metric_evidence(finding)?;
        Some(FindingRequest {
            message: build_metric_fix_request_message(
                &evidence,
                finding.service_name(),
                is_started_by_oneuptime,
            ),
            note: build_metric_fix_evidence_note(&evidence),
            // A metric names no code: the repository is the service's by its name.
            stack_trace: None,
            sample_trace_id: None,
        })
    }
}

/// `getSuggestion` of a metric finding.
pub async fn suggestion(
    code: &CodeTaskApiState,
    person: &InteractionProps,
    project_id: Uuid,
    insight_id: Uuid,
) -> Result<TelemetryAiFixSuggestion, DbError> {
    request_insight_fix::suggestion(code, &MetricRequests, person, project_id, insight_id).await
}

/// `createFixTask` of a metric finding.
pub async fn create_fix_task(
    code: &CodeTaskApiState,
    asked: TelemetryAiFixAsked<'_>,
) -> Result<Uuid, DbError> {
    request_insight_fix::create_fix_task(code, &MetricRequests, asked).await
}
