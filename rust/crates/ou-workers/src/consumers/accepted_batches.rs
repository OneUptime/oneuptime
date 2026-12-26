//! Batches that a Node.js server had accepted and not yet stored when this server took its place,
//! but for OpenTelemetry's own: syslog, Fluent, security events, Kubernetes costs and product
//! analytics. A job of theirs holds what that server had read of the request, not rows, so the
//! server's own ingest stores it, as it stores such a request today.

use crate::cron::HandlerError;
use async_trait::async_trait;
use ou_telemetry::OtlpIngestService;
use serde_json::{json, Value};
use std::fmt;
use std::sync::Arc;

/// What sent a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchSource {
    /// Senders of syslog.
    Syslog,
    /// Fluentd or Fluent Bit.
    Fluent,
    /// Senders of security events.
    SecurityEvents {
        /// What they are written in, where that is known.
        format: Option<String>,
        /// The connection they were sent through.
        connection_id: Option<String>,
    },
    /// The Kubernetes agent, which reports what its cluster costs.
    KubernetesCost,
    /// The recorder of a web page or an app.
    ProductAnalytics,
}

/// A batch that a Node.js server had accepted.
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptedBatch {
    /// What sent it.
    pub source: BatchSource,
    /// The project whose key it was sent with.
    pub project_id: String,
    /// The one service the key was for.
    pub pinned_service_name: Option<String>,
    /// The service its request named.
    pub service_name: Option<String>,
    /// What was read of its request.
    pub body: Value,
}

/// Stores batches that were accepted and not yet stored, as the server's ingest stores those that
/// arrive.
#[async_trait]
pub trait AcceptedBatchIngest: Send + Sync + fmt::Debug {
    /// Stores `batch`. Its logs are given to `otlp`, which its caller stores them from.
    async fn store(&self, batch: AcceptedBatch, otlp: Arc<OtlpIngestService>)
        -> Result<(), String>;
}

/// What sent the batch of a job of `telemetry_type` with this `payload`, and what was read of its
/// request; `None` for a job of another kind, or one that holds something else.
pub(super) fn accepted_from(telemetry_type: &str, payload: &Value) -> Option<(BatchSource, Value)> {
    let list = |name: &str| payload.get(name).filter(|value| value.is_array()).cloned();
    let text = |name: &str| {
        let text = payload.get(name)?.as_str()?;
        (!text.is_empty()).then(|| text.to_string())
    };
    match telemetry_type {
        "syslog" | "syslog-staged" => Some((BatchSource::Syslog, list("messages")?)),
        "fluentlogs" | "fluentlogs-staged" => Some((BatchSource::Fluent, list("entries")?)),
        "security-events" | "security-events-staged" => Some((
            BatchSource::SecurityEvents {
                format: text("format"),
                connection_id: text("connectionId"),
            },
            json!({ "events": list("events")? }),
        )),
        "kubernetes-cost-ingest" | "kubernetes-cost-ingest-staged" => {
            text("clusterName")?;
            Some((BatchSource::KubernetesCost, payload.clone()))
        }
        "product-analytics-events" => {
            text("rumApplicationId")?;
            Some((BatchSource::ProductAnalytics, payload.clone()))
        }
        _ => None,
    }
}

/// Why a batch cannot be stored on a server that was given no ingest for it.
pub(super) fn no_ingest(telemetry_type: &str) -> HandlerError {
    HandlerError::Failed(format!(
        "Telemetry ({telemetry_type}): this server has no ingest that stores the batch"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_of_a_node_server_says_what_sent_its_batch() {
        let lines = json!(["<13>first", "<13>second"]);
        assert_eq!(
            accepted_from("syslog-staged", &json!({ "messages": lines })),
            Some((BatchSource::Syslog, lines))
        );
        let records = json!([{ "log": "one" }]);
        assert_eq!(
            accepted_from("fluentlogs", &json!({ "entries": records })),
            Some((BatchSource::Fluent, records))
        );
        assert_eq!(
            accepted_from(
                "security-events-staged",
                &json!({ "events": [{ "a": 1 }], "format": "ocsf", "connectionId": "" }),
            ),
            Some((
                BatchSource::SecurityEvents {
                    format: Some("ocsf".into()),
                    connection_id: None,
                },
                json!({ "events": [{ "a": 1 }] })
            ))
        );
        let report = json!({ "clusterName": "one", "allocations": [] });
        assert_eq!(
            accepted_from("kubernetes-cost-ingest", &report),
            Some((BatchSource::KubernetesCost, report))
        );
        let events = json!({ "rumApplicationId": "a", "events": [], "metrics": [] });
        assert_eq!(
            accepted_from("product-analytics-events", &events),
            Some((BatchSource::ProductAnalytics, events))
        );
    }

    #[test]
    fn rows_and_open_telemetry_are_no_such_batch() {
        let rows = json!({ "rows": [{ "body": "one" }] });
        for telemetry_type in [
            "syslog",
            "fluentlogs-staged",
            "security-events",
            "kubernetes-cost-ingest",
            "product-analytics-events",
        ] {
            assert_eq!(
                accepted_from(telemetry_type, &rows),
                None,
                "{telemetry_type}"
            );
        }
        assert_eq!(accepted_from("logs", &json!({ "messages": [] })), None);
    }
}
