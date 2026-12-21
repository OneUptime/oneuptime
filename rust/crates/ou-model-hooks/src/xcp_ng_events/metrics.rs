//! XCP-ng probe metrics preparation, stale marker filtering, and pool assignment rules
//! (`Common/Server/Utils/XcpNg/XcpNgProbeMetrics.ts` and
//! `Common/Server/Utils/XcpNg/XcpNgPoolAssignment.ts` at `9d77202ce4e`).

use crate::xcp_ng_events::types::{
    normalize_pool_identifier, XCP_NG_POOL_ID_ATTRIBUTE, XCP_NG_POOL_NAME_ATTRIBUTE,
    XEN_ORCHESTRA_NAME_ATTRIBUTE,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// One pool identified in an XCP-ng probe collection's `resourceMetrics`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportedXcpNgPool {
    pub pool_identifier: String,
    pub reported_name: Option<String>,
}

/// Prepared OTLP `resourceMetrics` payload for ingest (`XcpNgProbeMetricsPayload`).
#[derive(Debug, Clone, Default)]
pub struct XcpNgProbeMetricsPayload {
    pub resource_metrics: Vec<Value>,
    pub resource_count: usize,
    pub datapoint_count: usize,
    pub dropped_pool_ids: Vec<String>,
}

fn is_dropped_resource_attr(key: &str) -> bool {
    key == XEN_ORCHESTRA_NAME_ATTRIBUTE
        || key.starts_with("oneuptime.")
        || key.starts_with("service.")
}

fn count_datapoints(scope_metrics: &[Value]) -> usize {
    let mut total = 0usize;
    for scope in scope_metrics {
        let Some(metrics) = scope.get("metrics").and_then(Value::as_array) else {
            continue;
        };
        for metric in metrics {
            for kind in ["gauge", "sum"] {
                if let Some(points) = metric
                    .get(kind)
                    .and_then(|body| body.get("dataPoints"))
                    .and_then(Value::as_array)
                {
                    total += points.len();
                }
            }
        }
    }
    total
}

/// Extracts the normalized lowercase pool UUID from an OTLP `resourceMetrics` entry
/// (`readResourcePoolId`).
pub fn read_resource_pool_id(entry: &Value) -> Option<String> {
    let attrs = entry
        .get("resource")
        .and_then(|r| r.get("attributes"))
        .and_then(Value::as_array)?;
    for attr in attrs {
        if attr.get("key").and_then(Value::as_str) != Some(XCP_NG_POOL_ID_ATTRIBUTE) {
            continue;
        }
        let text = attr
            .get("value")
            .and_then(|v| v.get("stringValue"))
            .and_then(Value::as_str)?;
        let normalized = normalize_pool_identifier(text);
        return (!normalized.is_empty()).then_some(normalized);
    }
    None
}

/// Lists all unique pools reported in `resourceMetrics`, sorted by `pool_identifier`
/// (`readReportedPools`).
pub fn read_reported_pools(resource_metrics: Option<&[Value]>) -> Vec<ReportedXcpNgPool> {
    let Some(entries) = resource_metrics else {
        return Vec::new();
    };
    let mut pools: BTreeMap<String, Option<String>> = BTreeMap::new();

    for entry in entries {
        let Some(pool_id) = read_resource_pool_id(entry) else {
            continue;
        };
        let mut reported_name: Option<String> = None;
        if let Some(attrs) = entry
            .get("resource")
            .and_then(|r| r.get("attributes"))
            .and_then(Value::as_array)
        {
            for attr in attrs {
                if attr.get("key").and_then(Value::as_str) == Some(XCP_NG_POOL_NAME_ATTRIBUTE) {
                    if let Some(text) = attr
                        .get("value")
                        .and_then(|v| v.get("stringValue"))
                        .and_then(Value::as_str)
                    {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() && normalize_pool_identifier(trimmed) != pool_id {
                            reported_name = Some(trimmed.to_string());
                        }
                    }
                }
            }
        }
        match pools.get_mut(&pool_id) {
            None => {
                pools.insert(pool_id, reported_name);
            }
            Some(slot) if slot.is_none() && reported_name.is_some() => {
                *slot = reported_name;
            }
            _ => {}
        }
    }

    pools
        .into_iter()
        .map(|(pool_identifier, reported_name)| ReportedXcpNgPool {
            pool_identifier,
            reported_name,
        })
        .collect()
}

/// Lists all unique normalized pool UUIDs reported in `resourceMetrics`, sorted
/// (`readReportedPoolIds`).
pub fn read_reported_pool_ids(resource_metrics: Option<&[Value]>) -> Vec<String> {
    read_reported_pools(resource_metrics)
        .into_iter()
        .map(|p| p.pool_identifier)
        .collect()
}

/// Filters and stamps OTLP `resourceMetrics` for the pools owned by this connection
/// (`XcpNgProbeMetrics.prepare`).
pub fn prepare_probe_metrics(
    resource_metrics: Option<&[Value]>,
    xen_orchestra_name: Option<&str>,
    pool_ids_to_keep: &HashSet<String>,
) -> XcpNgProbeMetricsPayload {
    let Some(entries) = resource_metrics else {
        return XcpNgProbeMetricsPayload::default();
    };
    let xo_name = xen_orchestra_name.map(str::trim).filter(|s| !s.is_empty());

    let mut prepared = Vec::new();
    let mut dropped: BTreeSet<String> = BTreeSet::new();
    let mut datapoint_count = 0usize;

    for entry in entries {
        let Some(scope_metrics) = entry.get("scopeMetrics").and_then(Value::as_array) else {
            continue;
        };
        let Some(pool_id) = read_resource_pool_id(entry) else {
            continue;
        };
        if !pool_ids_to_keep.contains(&pool_id) {
            dropped.insert(pool_id);
            continue;
        }

        let mut kept_attrs: Vec<Value> = entry
            .get("resource")
            .and_then(|r| r.get("attributes"))
            .and_then(Value::as_array)
            .map(|attrs| {
                attrs
                    .iter()
                    .filter(|attr| {
                        attr.get("key")
                            .and_then(Value::as_str)
                            .is_some_and(|k| !is_dropped_resource_attr(k))
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        if let Some(name) = xo_name {
            kept_attrs.push(json!({
                "key": XEN_ORCHESTRA_NAME_ATTRIBUTE,
                "value": { "stringValue": name }
            }));
        }

        datapoint_count += count_datapoints(scope_metrics);
        prepared.push(json!({
            "resource": { "attributes": kept_attrs },
            "scopeMetrics": scope_metrics
        }));
    }

    let resource_count = prepared.len();
    XcpNgProbeMetricsPayload {
        resource_metrics: prepared,
        resource_count,
        datapoint_count,
        dropped_pool_ids: dropped.into_iter().collect(),
    }
}

/// Returns `true` when `datapoint` is a Prometheus stale marker (`flags & 1 == 1` and no value)
/// (`isXcpNgStaleMarker`).
pub fn is_stale_marker(datapoint: &Value) -> bool {
    let Some(obj) = datapoint.as_object() else {
        return false;
    };
    let flags = obj.get("flags").and_then(Value::as_u64).unwrap_or(0);
    (flags & 1) == 1 && !obj.contains_key("asDouble") && !obj.contains_key("asInt")
}

fn keep_stale_markers_of(metric: &Value) -> Option<Value> {
    let obj = metric.as_object()?;
    for kind in ["gauge", "sum"] {
        let Some(body) = obj.get(kind).and_then(Value::as_object) else {
            continue;
        };
        let Some(points) = body.get("dataPoints").and_then(Value::as_array) else {
            continue;
        };
        let markers: Vec<Value> = points
            .iter()
            .filter(|dp| is_stale_marker(dp))
            .cloned()
            .collect();
        if markers.is_empty() {
            return None;
        }
        let mut next_body = body.clone();
        next_body.insert("dataPoints".to_string(), Value::Array(markers));
        let mut next_metric = obj.clone();
        next_metric.insert(kind.to_string(), Value::Object(next_body));
        return Some(Value::Object(next_metric));
    }
    None
}

/// Filters a failed collection's `resourceMetrics` down to stale markers only
/// (`XcpNgProbeMetrics.prepareStaleMarkers`).
pub fn prepare_stale_markers(
    resource_metrics: Option<&[Value]>,
    xen_orchestra_name: Option<&str>,
    pool_ids_to_keep: &HashSet<String>,
) -> XcpNgProbeMetricsPayload {
    let prepared = prepare_probe_metrics(resource_metrics, xen_orchestra_name, pool_ids_to_keep);
    let mut markers_only = Vec::new();
    let mut datapoint_count = 0usize;

    for entry in prepared.resource_metrics {
        let Some(entry_obj) = entry.as_object() else {
            continue;
        };
        let Some(scopes) = entry_obj.get("scopeMetrics").and_then(Value::as_array) else {
            continue;
        };
        let mut kept_scopes = Vec::new();
        for scope in scopes {
            let Some(scope_obj) = scope.as_object() else {
                continue;
            };
            let Some(metrics) = scope_obj.get("metrics").and_then(Value::as_array) else {
                continue;
            };
            let kept_metrics: Vec<Value> =
                metrics.iter().filter_map(keep_stale_markers_of).collect();
            if !kept_metrics.is_empty() {
                let mut next_scope: Map<String, Value> = scope_obj.clone();
                next_scope.insert("metrics".to_string(), Value::Array(kept_metrics));
                kept_scopes.push(Value::Object(next_scope));
            }
        }
        if !kept_scopes.is_empty() {
            datapoint_count += count_datapoints(&kept_scopes);
            let mut next_entry = entry_obj.clone();
            next_entry.insert("scopeMetrics".to_string(), Value::Array(kept_scopes));
            markers_only.push(Value::Object(next_entry));
        }
    }

    let resource_count = markers_only.len();
    XcpNgProbeMetricsPayload {
        resource_metrics: markers_only,
        resource_count,
        datapoint_count,
        dropped_pool_ids: prepared.dropped_pool_ids,
    }
}

/// Pool ownership decision for a probe connection (`XcpNgPoolAssignmentDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XcpNgPoolAssignmentDecision {
    Create,
    Keep,
    TakeOver,
    LeaveToAgent,
    LeaveToOtherConnection,
}

/// Existing pool ownership fields consulted by [`decide_pool_assignment`].
#[derive(Debug, Clone, Copy)]
pub struct XcpNgPoolReadBy<'a> {
    pub collection_method: Option<&'a str>,
    pub xcp_ng_connection_id: Option<&'a str>,
}

/// Decides whether a probe connection may write a pool's data (`decideXcpNgPoolAssignment`).
pub fn decide_pool_assignment(
    pool: Option<XcpNgPoolReadBy<'_>>,
    connection_id: &str,
) -> XcpNgPoolAssignmentDecision {
    let Some(pool) = pool else {
        return XcpNgPoolAssignmentDecision::Create;
    };
    let conn_id = connection_id.trim().to_ascii_lowercase();
    let pool_conn_id = pool
        .xcp_ng_connection_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let is_probe = pool.collection_method == Some("Probe");

    if is_probe {
        match pool_conn_id {
            None => XcpNgPoolAssignmentDecision::TakeOver,
            Some(existing) if existing == conn_id => XcpNgPoolAssignmentDecision::Keep,
            Some(_) => XcpNgPoolAssignmentDecision::LeaveToOtherConnection,
        }
    } else if pool_conn_id.is_none() {
        XcpNgPoolAssignmentDecision::TakeOver
    } else {
        XcpNgPoolAssignmentDecision::LeaveToAgent
    }
}

/// Returns `true` when the connection keeps and stores data for the pool (`isXcpNgPoolKept`).
pub const fn is_pool_kept(decision: XcpNgPoolAssignmentDecision) -> bool {
    matches!(
        decision,
        XcpNgPoolAssignmentDecision::Create
            | XcpNgPoolAssignmentDecision::Keep
            | XcpNgPoolAssignmentDecision::TakeOver
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metric_entry(pool_id: &str, pool_name: Option<&str>, points: Value) -> Value {
        let mut attrs = vec![json!({
            "key": XCP_NG_POOL_ID_ATTRIBUTE,
            "value": { "stringValue": pool_id }
        })];
        if let Some(name) = pool_name {
            attrs.push(json!({
                "key": XCP_NG_POOL_NAME_ATTRIBUTE,
                "value": { "stringValue": name }
            }));
        }
        json!({
            "resource": { "attributes": attrs },
            "scopeMetrics": [{
                "metrics": [{
                    "name": "xcp_ng.cpu",
                    "gauge": { "dataPoints": points }
                }]
            }]
        })
    }

    #[test]
    fn reported_pools_prepare_metrics_stale_markers_and_assignment_decisions() {
        assert!(read_reported_pools(None).is_empty());
        assert!(prepare_probe_metrics(None, None, &HashSet::new())
            .resource_metrics
            .is_empty());

        let entries = vec![
            metric_entry(
                "POOL-AAA",
                None,
                json!([{ "asDouble": 1.5 }, { "flags": 1 }]),
            ),
            metric_entry("pool-aaa", Some("Prod Pool"), json!([{ "flags": 1 }])),
            metric_entry("pool-bbb", Some("pool-bbb"), json!([{ "asInt": 2 }])),
            json!({ "resource": { "attributes": [] }, "scopeMetrics": [] }),
        ];
        let reported = read_reported_pools(Some(&entries));
        assert_eq!(reported.len(), 2);
        assert_eq!(reported[0].pool_identifier, "pool-aaa");
        assert_eq!(reported[0].reported_name.as_deref(), Some("Prod Pool"));
        assert_eq!(reported[1].pool_identifier, "pool-bbb");
        assert_eq!(reported[1].reported_name, None);
        assert_eq!(
            read_reported_pool_ids(Some(&entries)),
            vec!["pool-aaa".to_string(), "pool-bbb".to_string()]
        );

        let keep: HashSet<String> = ["pool-aaa".to_string()].into_iter().collect();
        let prep = prepare_probe_metrics(Some(&entries), Some("XO-1"), &keep);
        assert_eq!(prep.resource_count, 2);
        assert_eq!(prep.datapoint_count, 3);
        assert_eq!(prep.dropped_pool_ids, vec!["pool-bbb".to_string()]);

        let stale = prepare_stale_markers(Some(&entries), Some("XO-1"), &keep);
        assert_eq!(stale.resource_count, 2);
        assert_eq!(stale.datapoint_count, 2);
        assert!(!is_stale_marker(&json!("not-obj")));
        assert!(is_stale_marker(&json!({ "flags": 1 })));
        assert!(!is_stale_marker(&json!({ "flags": 1, "asDouble": 0.0 })));

        // decide_pool_assignment & is_pool_kept across all 5 decisions
        let d_create = decide_pool_assignment(None, "conn-1");
        assert_eq!(d_create, XcpNgPoolAssignmentDecision::Create);
        assert!(is_pool_kept(d_create));

        let d_takeover_probe = decide_pool_assignment(
            Some(XcpNgPoolReadBy {
                collection_method: Some("Probe"),
                xcp_ng_connection_id: None,
            }),
            "conn-1",
        );
        assert_eq!(d_takeover_probe, XcpNgPoolAssignmentDecision::TakeOver);
        assert!(is_pool_kept(d_takeover_probe));

        let d_keep = decide_pool_assignment(
            Some(XcpNgPoolReadBy {
                collection_method: Some("Probe"),
                xcp_ng_connection_id: Some("CONN-1"),
            }),
            "conn-1",
        );
        assert_eq!(d_keep, XcpNgPoolAssignmentDecision::Keep);
        assert!(is_pool_kept(d_keep));

        let d_other = decide_pool_assignment(
            Some(XcpNgPoolReadBy {
                collection_method: Some("Probe"),
                xcp_ng_connection_id: Some("conn-2"),
            }),
            "conn-1",
        );
        assert_eq!(d_other, XcpNgPoolAssignmentDecision::LeaveToOtherConnection);
        assert!(!is_pool_kept(d_other));

        let d_takeover_agent = decide_pool_assignment(
            Some(XcpNgPoolReadBy {
                collection_method: Some("Agent"),
                xcp_ng_connection_id: None,
            }),
            "conn-1",
        );
        assert_eq!(d_takeover_agent, XcpNgPoolAssignmentDecision::TakeOver);

        let d_agent = decide_pool_assignment(
            Some(XcpNgPoolReadBy {
                collection_method: Some("Agent"),
                xcp_ng_connection_id: Some("agent-1"),
            }),
            "conn-1",
        );
        assert_eq!(d_agent, XcpNgPoolAssignmentDecision::LeaveToAgent);
        assert!(!is_pool_kept(d_agent));
    }
}
