//! Where telemetry a background job reads itself is ingested (`ou_workers::TelemetryImporter`):
//! a cloud connection's read of its cloud's metrics (#14927), handed to the server's own
//! metrics ingest as a collector's cloud receiver would have sent them, as Node's App handed
//! the read its `OtelMetricsIngestService`.
//!
//! Where this process runs Telemetry, through the shared OTLP pipeline every other metric goes
//! through - drop filters, scrub and pipeline rules, retention, the project's budgets, the
//! catalog. Where it does not, the rows are written to the metrics store as they are, as
//! ingest writes a stream's metrics with no pipeline at hand.

use crate::probes::ClickHouseInserts;
use async_trait::async_trait;
use ou_ingest::otlp_bridge::ingest_otlp_metrics_raw;
use ou_telemetry::otlp_codec::decode_metrics_json;
use ou_telemetry::OtlpIngestService;
use ou_workers::TelemetryImporter;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// The server's metrics ingest, as the workers hand it telemetry.
pub struct ServerTelemetryImporter {
    otlp: Option<Arc<OtlpIngestService>>,
    store: ClickHouseInserts,
}

impl std::fmt::Debug for ServerTelemetryImporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerTelemetryImporter")
            .field("through_pipeline", &self.otlp.is_some())
            .finish_non_exhaustive()
    }
}

impl ServerTelemetryImporter {
    /// Through `otlp`, the process's shared ingest when it runs Telemetry, else straight into
    /// `store`.
    pub fn new(otlp: Option<Arc<OtlpIngestService>>, store: ClickHouseInserts) -> Self {
        Self { otlp, store }
    }
}

#[async_trait]
impl TelemetryImporter for ServerTelemetryImporter {
    async fn import_metrics(
        &self,
        project_id: Uuid,
        source_id: &str,
        payload: &Value,
    ) -> Result<usize, String> {
        let bytes = serde_json::to_vec(payload).map_err(|error| error.to_string())?;
        let request = decode_metrics_json(&bytes).map_err(|error| error.to_string())?;
        ingest_otlp_metrics_raw(
            &self.store,
            self.otlp.as_deref(),
            &project_id.to_string(),
            source_id,
            None,
            &request,
            false,
            u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        )
        .await
        .map_err(|error| error.to_string())
    }
}
