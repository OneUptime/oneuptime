//! How long each monitor took to answer each probe at the last check
//! (`POST /network-device/latency-matrix`, Node's `NetworkLatencyMatrix`).

use super::reads::{answer, any_of, id_in, related, text_in, ProjectReads, Rows};
use super::{assert_can_read, auth_project_request, now_of};
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Utc};
use ou_db_pg::PgRow;
use ou_kubernetes::js_builtins::serialize_optional_number;
use ou_model_hooks::js;
use ou_model_hooks::line_items::read_date;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A row for each monitor, a column for each probe.
#[derive(Default, Serialize)]
struct Matrix {
    monitors: Vec<Named>,
    probes: Vec<Named>,
    /// By monitor, then by probe: one for every pair.
    cells: HashMap<String, HashMap<String, Cell>>,
}

#[derive(Serialize)]
struct Named {
    id: String,
    name: String,
}

/// What a probe found at its last check of a monitor.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Cell {
    monitor_id: String,
    probe_id: String,
    /// Whether the probe has checked the monitor at all.
    has_data: bool,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_number"
    )]
    latency_in_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_online: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    age_in_seconds: Option<i64>,
}

pub(super) async fn network_device_latency_matrix(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    // The page is about monitors, so that is what somebody who reads neither is told they lack.
    assert_can_read("Monitor", &props)?;
    assert_can_read("Probe", &props)?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(Matrix::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    answer(matrix(&reads, now_of(&state)).await?)
}

async fn matrix(reads: &ProjectReads, now: DateTime<Utc>) -> Result<Matrix, DomainError> {
    let select = json!({ "_id": true, "name": true });
    let probes: Vec<Named> = reads
        .rows("Probe", Rows::of(json!({}), select))
        .await?
        .iter()
        .filter_map(|probe| named(probe, "Probe"))
        .collect();
    let select = json!({
        "_id": true,
        "monitorId": true,
        "probeId": true,
        "monitor": { "_id": true, "name": true },
    });
    let pairs = reads
        .rows("MonitorProbe", Rows::of(json!({}), select))
        .await?;
    let checks = last_checks(reads, &pairs).await?;

    let mut monitors = Vec::new();
    let mut seen = HashSet::new();
    let mut found: HashMap<(String, String), &Value> = HashMap::new();
    for pair in &pairs {
        // Without its monitor it is left over from one that was deleted.
        let (Some(probe_id), Some(monitor)) = (
            id_in(pair, "probeId"),
            related(pair, "monitor").and_then(|monitor| named(monitor, "Monitor")),
        ) else {
            continue;
        };
        if let Some(check) = id_in(pair, "_id").and_then(|id| checks.get(&id)) {
            found.insert((monitor.id.clone(), probe_id), check);
        }
        if seen.insert(monitor.id.clone()) {
            monitors.push(monitor);
        }
    }
    let cells = monitors
        .iter()
        .map(|monitor| {
            let row = probes.iter().map(|probe| {
                let check = found.get(&(monitor.id.clone(), probe.id.clone()));
                let cell = cell_of(monitor, probe, check.copied(), now);
                (probe.id.clone(), cell)
            });
            (monitor.id.clone(), row.collect())
        })
        .collect();
    Ok(Matrix {
        monitors,
        probes,
        cells,
    })
}

fn named(row: &PgRow, unnamed: &str) -> Option<Named> {
    Some(Named {
        id: id_in(row, "_id")?,
        name: text_in(row, "name")
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| unnamed.to_string()),
    })
}

/// The last check of each pair, by the pair's id. As the server reads them: a check is kept from
/// those who may not see all of it, and only its time, its latency and whether it succeeded
/// leave here.
async fn last_checks(
    reads: &ProjectReads,
    pairs: &[PgRow],
) -> Result<HashMap<String, Value>, DomainError> {
    let ids: Vec<String> = pairs.iter().filter_map(|pair| id_in(pair, "_id")).collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let select = json!({ "_id": true, "lastMonitoringLog": true });
    let rows = reads
        .of_server()
        .rows(
            "MonitorProbe",
            Rows::of(json!({ "_id": any_of(ids) }), select),
        )
        .await?;
    let checks = rows.into_iter().filter_map(|mut row| {
        let check = row.remove("lastMonitoringLog")?;
        Some((id_in(&row, "_id")?, check))
    });
    Ok(checks.collect())
}

/// Of a monitor with several steps, the one that was checked last speaks for all.
fn cell_of(monitor: &Named, probe: &Named, check: Option<&Value>, now: DateTime<Utc>) -> Cell {
    let checked_at = |step: &PgRow| read_date(step.get("monitoredAt"));
    let last = check.and_then(Value::as_object).and_then(|steps| {
        let steps = steps.values().filter_map(Value::as_object);
        steps.max_by_key(|step| checked_at(step).map_or(0, |at| at.timestamp_millis()))
    });
    let age = last.and_then(checked_at).map(|at| {
        let seconds = (now - at).num_milliseconds() as f64 / 1000.0;
        js::round(seconds).max(0.0) as i64
    });
    Cell {
        monitor_id: monitor.id.clone(),
        probe_id: probe.id.clone(),
        has_data: last.is_some(),
        latency_in_ms: last.and_then(|step| step.get("responseTimeInMs")?.as_f64()),
        is_online: last.and_then(|step| step.get("isOnline")?.as_bool()),
        age_in_seconds: age,
    }
}
