//! SNMP table definition merging, probe walk request generation, snapshot
//! materialization, and cell-capped snapshot merging (`#14428` Finding 3,
//! matching Node's `SnmpTableSnapshot.ts`).

use crate::criteria_types::normalize_snmp_oid;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// Maximum SNMP table definitions honored per device.
pub const MAX_SNMP_TABLES: usize = 20;
/// Maximum total cells kept in `NetworkDevice.snmpTableSnapshot`.
pub const MAX_STORED_TABLE_CELLS: usize = 5_000;
/// Default maximum rows requested per table walk.
pub const DEFAULT_TABLE_MAX_ROWS: u32 = 256;

fn normalize_table_key(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

/// Resolves effective `SnmpTableDefinition`s for a device by merging any linked
/// `NetworkDeviceOidTemplate.tables` with `device_snmp_tables` (device overrides
/// template by normalized `key`), capped at [`MAX_SNMP_TABLES`].
pub async fn resolve_effective_tables(
    pool: &PgPool,
    project_id: Uuid,
    oid_template_id: Option<Uuid>,
    device_snmp_tables: Option<&Value>,
) -> Vec<Value> {
    let mut merged: Vec<(String, Value)> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    let mut push_defs = |val: Option<&Value>| {
        let Some(arr) = val.and_then(Value::as_array) else {
            return;
        };
        for item in arr {
            let Some(key) = item
                .get("key")
                .and_then(Value::as_str)
                .map(normalize_table_key)
                .filter(|k| !k.is_empty())
            else {
                continue;
            };
            if let Some(&pos) = index_by_key.get(&key) {
                merged[pos] = (key, item.clone());
            } else if merged.len() < MAX_SNMP_TABLES {
                index_by_key.insert(key.clone(), merged.len());
                merged.push((key, item.clone()));
            }
        }
    };

    if let Some(tid) = oid_template_id {
        if let Ok(Some(row)) = sqlx::query(
            r#"SELECT "tables" FROM "NetworkDeviceOidTemplate"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(tid)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        {
            let tpl_tables: Option<Value> = row.try_get("tables").ok().flatten();
            push_defs(tpl_tables.as_ref());
        }
    }
    push_defs(device_snmp_tables);

    merged.into_iter().map(|(_, v)| v).collect()
}

/// Converts `SnmpTableDefinition` JSON entries into probe `SnmpTableWalkRequest` JSON objects
/// (`{ key, columnOids, maxRows }`) for `ou-ingest/src/probe_work.rs::claim_network_devices`.
pub fn to_walk_requests(definitions: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for def in definitions.iter().take(MAX_SNMP_TABLES) {
        let Some(key) = def
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|k| !k.is_empty())
        else {
            continue;
        };
        let mut col_oids: Vec<String> = Vec::new();
        if let Some(cols) = def.get("columns").and_then(Value::as_array) {
            for col in cols {
                if let Some(oid) = col.get("oid").and_then(Value::as_str) {
                    let norm = normalize_snmp_oid(oid);
                    if !norm.is_empty() && !col_oids.contains(&norm) {
                        col_oids.push(norm);
                    }
                }
            }
        }
        if col_oids.is_empty() {
            continue;
        }
        let max_rows = def
            .get("maxRows")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
            .unwrap_or(DEFAULT_TABLE_MAX_ROWS);
        out.push(json!({
            "key": key,
            "columnOids": col_oids,
            "maxRows": max_rows,
        }));
    }
    out
}

/// Materializes probe `snmpResponse.tableResults` against effective `definitions` into
/// `Vec<SnmpTableSnapshot>` (`{ key, name, columns, rows, failureCause? }`).
pub fn materialize_table_snapshots(definitions: &[Value], snmp_response: &Value) -> Vec<Value> {
    let mut results_by_key: HashMap<String, &Value> = HashMap::new();
    if let Some(arr) = snmp_response.get("tableResults").and_then(Value::as_array) {
        for r in arr {
            if let Some(k) = r
                .get("key")
                .and_then(Value::as_str)
                .map(normalize_table_key)
                .filter(|k| !k.is_empty())
            {
                results_by_key.insert(k, r);
            }
        }
    }

    let mut snapshots = Vec::new();
    for def in definitions {
        let Some(key_raw) = def
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|k| !k.is_empty())
        else {
            continue;
        };
        let norm_key = normalize_table_key(key_raw);
        let name = def
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(key_raw);

        let columns = def
            .get("columns")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let Some(raw_res) = results_by_key.get(&norm_key).copied() else {
            continue;
        };

        let failure_cause = raw_res
            .get("failureCause")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        // Organize returned cells by row index.
        // Probe wire format emits `rows: [{ index, values: { oid: val } }]` (`SnmpTableResultRow`);
        // also accept legacy `cells` map and raw `entries`/`varbinds` arrays.
        let mut raw_rows: BTreeMap<String, HashMap<String, Value>> = BTreeMap::new();
        if let Some(rows_arr) = raw_res.get("rows").and_then(Value::as_array) {
            for r in rows_arr {
                let idx = r
                    .get("index")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                if idx.is_empty() {
                    continue;
                }
                let entry = raw_rows.entry(idx).or_default();
                if let Some(cells) = r
                    .get("values")
                    .or_else(|| r.get("cells"))
                    .and_then(Value::as_object)
                {
                    for (oid, val) in cells {
                        entry.insert(normalize_snmp_oid(oid), val.clone());
                    }
                }
            }
        } else if let Some(entries) = raw_res
            .get("entries")
            .or_else(|| raw_res.get("varbinds"))
            .and_then(Value::as_array)
        {
            for item in entries {
                let Some(full_oid) = item.get("oid").and_then(Value::as_str) else {
                    continue;
                };
                let norm_full = normalize_snmp_oid(full_oid);
                for col in &columns {
                    let Some(col_oid_raw) = col.get("oid").and_then(Value::as_str) else {
                        continue;
                    };
                    let col_oid = normalize_snmp_oid(col_oid_raw);
                    let prefix = format!("{col_oid}.");
                    if let Some(row_idx) = norm_full.strip_prefix(&prefix) {
                        if !row_idx.is_empty() {
                            raw_rows
                                .entry(row_idx.to_string())
                                .or_default()
                                .insert(col_oid, item.get("value").cloned().unwrap_or(Value::Null));
                        }
                    }
                }
            }
        }

        let mut out_rows = Vec::with_capacity(raw_rows.len());
        for (row_idx, cell_map) in raw_rows {
            let mut label_parts: Vec<String> = Vec::new();
            let mut out_cells = Map::new();

            for col in &columns {
                let Some(col_oid_raw) = col.get("oid").and_then(Value::as_str) else {
                    continue;
                };
                let col_oid = normalize_snmp_oid(col_oid_raw);
                let Some(raw_val) = cell_map.get(&col_oid) else {
                    continue;
                };
                let raw_str = value_to_raw_string(raw_val);
                let raw_num = value_to_f64(raw_val);

                let scale = col.get("scale").and_then(Value::as_f64).unwrap_or(1.0);
                let offset = col.get("offset").and_then(Value::as_f64).unwrap_or(0.0);
                let scaled_num = raw_num.map(|n| n * scale + offset);

                let display = col
                    .get("valueLabels")
                    .and_then(Value::as_object)
                    .and_then(|vl| vl.get(&raw_str).and_then(Value::as_str))
                    .map(ToString::to_string)
                    .unwrap_or_else(|| match scaled_num {
                        Some(n)
                            if (scale - 1.0).abs() > f64::EPSILON
                                || offset.abs() > f64::EPSILON =>
                        {
                            format!("{n}")
                        }
                        _ => raw_str.clone(),
                    });

                let is_healthy = col
                    .get("healthyValues")
                    .and_then(Value::as_array)
                    .filter(|arr| !arr.is_empty())
                    .map(|healthy| {
                        healthy.iter().any(|hv| {
                            let h_str = value_to_raw_string(hv);
                            h_str.eq_ignore_ascii_case(&raw_str)
                                || h_str.eq_ignore_ascii_case(&display)
                        })
                    });

                if col.get("isRowLabel") == Some(&Value::Bool(true)) && !display.trim().is_empty() {
                    label_parts.push(display.clone());
                }

                let mut cell_obj = Map::new();
                cell_obj.insert("raw".to_string(), Value::String(raw_str));
                cell_obj.insert("display".to_string(), Value::String(display));
                if let Some(n) = scaled_num {
                    cell_obj.insert("numeric".to_string(), json!(n));
                }
                if let Some(h) = is_healthy {
                    cell_obj.insert("isHealthy".to_string(), Value::Bool(h));
                }
                out_cells.insert(col_oid, Value::Object(cell_obj));
            }

            let label = if label_parts.is_empty() {
                row_idx.clone()
            } else {
                label_parts.join(" / ")
            };
            out_rows.push(json!({
                "index": row_idx,
                "label": label,
                "cells": out_cells,
            }));
        }

        let mut snap = json!({
            "key": key_raw,
            "name": name,
            "columns": columns,
            "rows": out_rows,
        });
        if let (Some(cause), Some(obj)) = (failure_cause, snap.as_object_mut()) {
            obj.insert("failureCause".to_string(), Value::String(cause));
        }
        snapshots.push(snap);
    }
    snapshots
}

/// Merges fresh `snapshots` with `previous_snapshot` stored on `NetworkDevice.snmpTableSnapshot`:
/// a failed table preserves its previous rows, and total stored cells are capped at
/// [`MAX_STORED_TABLE_CELLS`].
pub fn merge_table_snapshots(snapshots: &[Value], previous_snapshot: Option<&Value>) -> Value {
    let mut prev_by_key: HashMap<String, &Value> = HashMap::new();
    let prev_arr = previous_snapshot.and_then(|v| {
        v.as_array()
            .or_else(|| v.get("tables").and_then(Value::as_array))
    });
    if let Some(arr) = prev_arr {
        for item in arr {
            if let Some(k) = item
                .get("key")
                .and_then(Value::as_str)
                .map(normalize_table_key)
                .filter(|k| !k.is_empty())
            {
                prev_by_key.insert(k, item);
            }
        }
    }

    let mut total_cells = 0usize;
    let mut merged = Vec::with_capacity(snapshots.len());
    for snap in snapshots {
        let mut entry = snap.clone();
        let has_failure = entry
            .get("failureCause")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if has_failure {
            if let Some(key) = entry
                .get("key")
                .and_then(Value::as_str)
                .map(normalize_table_key)
            {
                if let Some(prev) = prev_by_key.get(&key) {
                    if let (Some(prev_rows), Some(obj)) =
                        (prev.get("rows").cloned(), entry.as_object_mut())
                    {
                        obj.insert("rows".to_string(), prev_rows);
                    }
                }
            }
        }

        if let Some(rows) = entry.get_mut("rows").and_then(Value::as_array_mut) {
            let mut kept = Vec::with_capacity(rows.len());
            for row in rows.drain(..) {
                let row_cells = row
                    .get("cells")
                    .and_then(Value::as_object)
                    .map_or(0, Map::len);
                if total_cells + row_cells > MAX_STORED_TABLE_CELLS && !kept.is_empty() {
                    break;
                }
                total_cells += row_cells;
                kept.push(row);
            }
            *rows = kept;
        }
        merged.push(entry);
    }
    Value::Array(merged)
}

fn value_to_raw_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn value_to_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<f64>().ok().filter(|f| f.is_finite())
            }
        }
        _ => None,
    }
}
