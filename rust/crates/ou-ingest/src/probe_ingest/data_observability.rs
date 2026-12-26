//! Data Observability's conversation with a customer's probe
//! (`POST /probe/data-observability/{work,result}`): the databases the probe collects that are
//! due, claimed for it, and what it read of each, queued for a worker.
//!
//! Which databases those are, and what is read of them, is `ou-domain-platform`'s to say, a crate
//! above this one: the server hands it in ([`ProbeIngestState::with_data_observability`]).

use super::*;
use async_trait::async_trait;
use ou_monitor::probe_step_gate::probe_capability::DATA_OBSERVABILITY_COLLECT;

/// What hands a probe the databases it collects.
#[async_trait]
pub trait ProbeDataObservability: Send + Sync {
    /// The probe's stores that are due, claimed for it, each as the work its collector reads.
    async fn work(&self, probe_id: Uuid, now: DateTime<Utc>) -> Result<Vec<Value>, String>;

    /// When the probe's next store is due after `after`; none when none is to come.
    async fn next_due_at(
        &self,
        probe_id: Uuid,
        after: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, String>;
}

impl ProbeIngestState {
    /// Hands probes the databases they collect for Data Observability through `stores`; without
    /// it, they are handed none.
    #[must_use]
    pub fn with_data_observability(mut self, stores: Arc<dyn ProbeDataObservability>) -> Self {
        self.data_observability = Some(stores);
        self
    }
}

pub(super) async fn data_observability_work(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (probe, data) = state.authorize_json_request(&headers, peer, &body).await?;
    let empty = json!({ "stores": [] });
    let _slot = scheduling_slot(
        &state,
        ProbeSchedulingLane::Work,
        &probe.id,
        &data,
        "RetryAllWorkWhenBusy",
        empty.clone(),
    )
    .await?;
    let (Some(stores), Ok(probe_id)) = (&state.data_observability, Uuid::parse_str(&probe.id))
    else {
        return Ok((StatusCode::OK, Json(empty)).into_response());
    };
    let poll_started_at = Utc::now();
    // A probe that cannot collect is handed nothing, and nothing is claimed for it.
    let can_collect = probe_has_capability(&data, DATA_OBSERVABILITY_COLLECT);
    let work = if can_collect {
        stores
            .work(probe_id, poll_started_at)
            .await
            .map_err(|error| {
                tracing::error!("Data Observability: the databases probe {probe_id} collects could not be claimed: {error}");
                unexplained_failure()
            })?
    } else {
        Vec::new()
    };
    // A due time that cannot be read is not told, and the probe keeps its own pace.
    let next_due_at = if can_collect && work.is_empty() {
        let next = stores.next_due_at(probe_id, poll_started_at).await;
        next.unwrap_or_else(|error| {
            tracing::debug!("Data Observability: when probe {probe_id} is to collect next could not be read: {error}");
            None
        })
    } else {
        None
    };
    record_pending_work_hint(
        &state,
        &probe.id,
        pending_work_feature::DATA_OBSERVABILITY,
        !work.is_empty(),
        poll_started_at,
        next_due_at,
    )
    .await;
    Ok((StatusCode::OK, Json(json!({ "stores": work }))).into_response())
}

pub(super) async fn data_observability_result(
    State(state): State<ProbeIngestState>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    enqueue_authenticated_probe(
        &state,
        &headers,
        peer,
        &body,
        "probe-data-observability",
        "result",
    )
    .await
}
