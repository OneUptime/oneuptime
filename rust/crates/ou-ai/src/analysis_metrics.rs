//! How long an incident waited for the analysis of OneUptime AI
//! (`oneuptime.incident.time-to-rca`, Node's `recordTimeToRootCausePostedMetric`): a team charts
//! it to see whether the AI is quicker than its people.
//!
//! The metrics of incidents are the app's, so it installs what writes this one at boot
//! ([`install_analysis_metrics`]). A server that installed none writes none.

use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// What writes the metric.
pub trait AnalysisMetrics: Send + Sync + std::fmt::Debug {
    /// The analysis of the incident is posted, just now. Never said of a second look at it. Whoever
    /// says so does not wait for the metric.
    fn incident_analysed(&self, project_id: Uuid, incident_id: Uuid);
}

static METRICS: OnceLock<Arc<dyn AnalysisMetrics>> = OnceLock::new();

/// Installs what writes the metric (once, at boot): `false` when something already was.
pub fn install_analysis_metrics(metrics: Arc<dyn AnalysisMetrics>) -> bool {
    METRICS.set(metrics).is_ok()
}

/// Has the metric of an incident written whose analysis is posted.
pub(crate) fn incident_analysed(project_id: Uuid, incident_id: Uuid) {
    if let Some(metrics) = METRICS.get() {
        metrics.incident_analysed(project_id, incident_id);
    }
}
