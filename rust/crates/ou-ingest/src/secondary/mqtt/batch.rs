//! Batched ingestion for MQTT publishes received on a single connection.
//!
//! A gateway multiplexing many devices over one MQTT connection can send tens or hundreds of
//! publishes per second. Combining every publish already decoded from the connection into one
//! [`OtlpMetricsRequest`] writes them in a single WAL append and fsync, while preserving per-message
//! socket-read timestamps, per-device scope checks, and `#15722` (no acknowledgement until stored).

use super::readings::read_publish;
use super::{
    count_mqtt_rejected, for_log, MqttBroker, MqttPacket, MqttSessionAuth, PublishOutcome, Refusal,
};
use crate::otlp_bridge::ingest_otlp_metrics_raw;
use chrono::{DateTime, Utc};
use ou_runtime::app_metrics::telemetry_ingest::{self, IngestRoute};
use ou_telemetry::auth::TelemetryIngestSurface;
use ou_telemetry::otlp_codec::{OtlpMetricsRequest, ResourceMetrics};
use std::collections::HashMap;
use std::time::Instant;

/// Maximum buffered publish payload bytes held ahead of an in-flight WAL write per connection.
pub(super) const MAX_PENDING_PUBLISH_BYTES: usize = 4 * 1024 * 1024;

/// A single MQTT PUBLISH decoded from the connection and stamped with the instant it was read.
pub(super) struct QueuedPublish {
    pub(super) topic: String,
    pub(super) payload: Vec<u8>,
    pub(super) received_at: DateTime<Utc>,
    pub(super) ack: Option<MqttPacket>,
    pub(super) qos2_new_pid: Option<u16>,
    pub(super) already_ingested: bool,
}

/// Outcome of writing one batch of publishes from a connection.
pub(super) struct BatchWriteResult {
    pub(super) outcome: PublishOutcome,
    pub(super) acks: Vec<MqttPacket>,
    pub(super) qos2_new_pids: Vec<u16>,
}

/// Merges `incoming` into `merged`, grouping publishes for the same fleet into a single
/// `ResourceMetrics` entry while preserving arrival order of metrics.
fn merge_resource_metrics(
    merged: &mut Vec<ResourceMetrics>,
    fleet_index: &mut HashMap<String, usize>,
    fleet_key: String,
    incoming: OtlpMetricsRequest,
) {
    for mut rm in incoming.resource_metrics {
        if let Some(&idx) = fleet_index.get(&fleet_key) {
            if let (Some(dst_scope), Some(mut src_scope)) = (
                merged[idx].scope_metrics.first_mut(),
                rm.scope_metrics.pop(),
            ) {
                dst_scope.metrics.append(&mut src_scope.metrics);
                continue;
            }
        }
        let idx = merged.len();
        merged.push(rm);
        fleet_index.insert(fleet_key.clone(), idx);
    }
}

impl MqttBroker {
    /// Takes a batch of PUBLISH packets from one connection in a single WAL write and returns the
    /// acknowledgements to send in order when the write succeeds.
    pub(super) async fn ingest_publish_batch(
        &self,
        auth: MqttSessionAuth,
        client: String,
        batch: Vec<QueuedPublish>,
    ) -> BatchWriteResult {
        let started = Instant::now();
        let record_metric = |outcome: &str, bytes: u64| {
            telemetry_ingest::record_request(
                IngestRoute::new("metrics", TelemetryIngestSurface::Mqtt.as_slug()),
                outcome,
                started.elapsed().as_secs_f64() * 1000.0,
                bytes,
            );
        };
        let qos2_new_pids: Vec<u16> = batch.iter().filter_map(|item| item.qos2_new_pid).collect();

        if let Err(refusal) = self.check_session(&auth).await {
            self.log_turned_away(format_args!("MQTT: closing client {client}: {refusal}"));
            return match refusal {
                Refusal::NotAllowed(_) => BatchWriteResult {
                    outcome: PublishOutcome::Revoked,
                    acks: Vec::new(),
                    qos2_new_pids,
                },
                Refusal::Unavailable => {
                    for item in &batch {
                        if !item.already_ingested {
                            record_metric("error", item.payload.len() as u64);
                        }
                    }
                    BatchWriteResult {
                        outcome: PublishOutcome::Refused,
                        acks: Vec::new(),
                        qos2_new_pids,
                    }
                }
            };
        }

        let (project_id, source_id, own_device) = match &auth {
            MqttSessionAuth::ServerKey {
                project_id, key_id, ..
            } => (project_id.as_str(), key_id.as_str(), None),
            MqttSessionAuth::Device {
                project_id,
                credential_id,
                fleet_name,
                external_id,
                ..
            } => (
                project_id.as_str(),
                credential_id.as_str(),
                Some((fleet_name.as_str(), external_id.as_str())),
            ),
        };

        let mut acks = Vec::with_capacity(batch.len());
        let mut merged_resource_metrics: Vec<ResourceMetrics> = Vec::new();
        let mut fleet_index: HashMap<String, usize> = HashMap::new();
        let mut accepted_payload_sizes: Vec<u64> = Vec::new();
        let mut total_payload_bytes: u64 = 0;

        for item in batch {
            if let Some(ack) = item.ack {
                acks.push(ack);
            }
            if item.already_ingested {
                continue;
            }
            let payload_len = item.payload.len() as u64;
            let published = match read_publish(&item.topic, &item.payload, item.received_at) {
                Ok(published) => published.into_sign_of_life(),
                Err(why) => {
                    let topic = for_log(&item.topic);
                    tracing::warn!(project_id, "MQTT: dropped publish to {topic}: {why}");
                    record_metric("rejected", payload_len);
                    count_mqtt_rejected("malformed_payload");
                    continue;
                }
            };
            if let Some((fleet, device)) = own_device {
                if !auth.speaks_for(&published.device) {
                    let topic = for_log(&item.topic);
                    let why = format!(
                        "The credential is scoped to fleet {}, device {}.",
                        for_log(fleet),
                        for_log(device)
                    );
                    tracing::warn!(project_id, "MQTT: dropped publish to {topic}: {why}");
                    record_metric("rejected", payload_len);
                    count_mqtt_rejected("device_scope_violation");
                    continue;
                }
            }
            if self.is_ingestion_disabled() {
                count_mqtt_rejected("disabled");
                continue;
            }
            let fleet_key = own_device
                .map(|(fleet, _)| fleet)
                .unwrap_or(published.device.fleet)
                .to_string();
            let otlp_req = published.into_metrics(own_device.map(|(fleet, _)| fleet));
            merge_resource_metrics(
                &mut merged_resource_metrics,
                &mut fleet_index,
                fleet_key,
                otlp_req,
            );
            accepted_payload_sizes.push(payload_len);
            total_payload_bytes = total_payload_bytes.saturating_add(payload_len);
        }

        if !merged_resource_metrics.is_empty() {
            let merged = OtlpMetricsRequest {
                resource_metrics: merged_resource_metrics,
            };
            let taken = ingest_otlp_metrics_raw(
                self.ingest_buffer.as_ref(),
                self.otlp_service.as_deref(),
                project_id,
                source_id,
                None,
                &merged,
                total_payload_bytes,
            )
            .await
            .inspect_err(|error| {
                let why = "what it sent cannot be taken now";
                self.log_turned_away(format_args!(
                    "MQTT: closing client {client}: {why}: {error}"
                ));
            })
            .is_ok();
            let metric_outcome = if taken { "accepted" } else { "error" };
            for size in accepted_payload_sizes {
                record_metric(metric_outcome, size);
            }
            if !taken {
                return BatchWriteResult {
                    outcome: PublishOutcome::Refused,
                    acks: Vec::new(),
                    qos2_new_pids,
                };
            }
            if let MqttSessionAuth::ServerKey { key_id, .. } = &auth {
                let (store, key_id) = (self.key_store.clone(), key_id.clone());
                tokio::spawn(async move { store.mark_key_used(&key_id).await });
            }
        }

        BatchWriteResult {
            outcome: PublishOutcome::Taken,
            acks,
            qos2_new_pids,
        }
    }
}
