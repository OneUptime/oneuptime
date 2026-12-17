//! Full server-side Network Device SNMP/ICMP poll processing pipeline (`#14428` Finding 3,
//! matching Node's `NetworkDeviceWalkUtil.processWalkResult`):
//!
//! 1. Server-side interface, Fibre Channel, and OID counter rate computation (`snmp_rates`)
//! 2. SNMP table materialization & cell-capped snapshot merge (`snmp_tables`)
//! 3. Optical transceiver DOM snapshot merge & 30-day RX history (`snmp_transceivers`)
//! 4. CAS out-of-order `NetworkDevice` inventory, `systemInfo`, `entityInfo`, LLDP/CDP,
//!    and accurate `interfacesUp`/`interfacesDown` sync (skipping `monitoringMethod == 'Monitor'`)
//! 5. `NetworkInterface` upsert + unmonitored interface pruning before metrics & evaluation
//! 6. `NetworkEndpoint` upsert + uplink filtering + CAS ARP MAC learning
//! 7. ClickHouse `MetricItemV3` write (`save_walk_metrics`)
//! 8. Monitor fan-out with top-level `isOnline`, `responseTimeInMs`, `isTimeout`.

use crate::criteria::stored_id;
use crate::evaluator::{EvaluationError, PgMonitorEvaluator};
use crate::monitor_metrics::{names, serialize_metric_points_ndjson, MonitorMetricPoint};
use crate::snmp_rates::{
    attach_interface_rates, attach_oid_rates, build_rate_baseline_walk_log, FIBRE_CHANNEL_COUNTERS,
};
use crate::snmp_tables::{
    materialize_table_snapshots, merge_table_snapshots, resolve_effective_tables,
};
use crate::snmp_transceivers::merge_transceiver_snapshot;
use crate::snmp_trap_routing::{canonicalize_ip_or_host, find_monitors_for_network_device};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_domain_core::network_manufacturer::refresh_manufacturer;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

const MAX_NEIGHBORS: usize = 256;
const MAX_INTERFACE_METRICS: usize = 200;
const MAX_FC_METRICS: usize = 4_096;
const MAX_OID_METRICS: usize = 200;
const MAX_TABLE_METRICS: usize = 1_000;
const MAX_TRANSCEIVER_METRICS: usize = 2_048;

/// Outcome of processing one probe network-device poll report.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkDevicePollResult {
    pub device_id: Option<Uuid>,
    pub inventory_updated: bool,
    pub skipped_out_of_order: bool,
    pub skipped_monitor_only: bool,
    pub interfaces_upserted: usize,
    pub endpoints_upserted: usize,
    pub metric_points_written: usize,
    pub monitors_evaluated: usize,
}

fn truncate_str(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        return None;
    }
    Some(s.chars().take(max_chars).collect())
}

fn finite_f64(v: Option<&Value>) -> Option<f64> {
    v.and_then(|x| {
        x.as_f64()
            .or_else(|| x.as_i64().map(|i| i as f64))
            .or_else(|| x.as_u64().map(|u| u as f64))
            .or_else(|| x.as_str()?.trim().parse::<f64>().ok())
    })
    .filter(|n| n.is_finite())
}

fn normalize_mac(raw: &str) -> Option<String> {
    let hex: String = raw
        .chars()
        .filter(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if hex.len() != 12 {
        return None;
    }
    // Reject all-zero and broadcast MACs.
    if hex == "000000000000" || hex == "ffffffffffff" {
        return None;
    }
    Some(format!(
        "{}:{}:{}:{}:{}:{}",
        &hex[0..2],
        &hex[2..4],
        &hex[4..6],
        &hex[6..8],
        &hex[8..10],
        &hex[10..12]
    ))
}

fn iface_admin_up(iface: &Value) -> bool {
    iface
        .get("isAdministrativelyUp")
        .and_then(Value::as_bool)
        .or_else(|| {
            iface
                .get("adminStatus")
                .and_then(Value::as_str)
                .map(|s| s.eq_ignore_ascii_case("up"))
        })
        .unwrap_or(true)
}

fn iface_oper_up(iface: &Value) -> bool {
    iface
        .get("isOperationallyUp")
        .and_then(Value::as_bool)
        .or_else(|| {
            iface
                .get("operStatus")
                .and_then(Value::as_str)
                .map(|s| s.eq_ignore_ascii_case("up"))
        })
        .unwrap_or(false)
}

fn iface_index(iface: &Value) -> Option<i32> {
    iface
        .get("index")
        .or_else(|| iface.get("interfaceIndex"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str()?.trim().parse::<i64>().ok())
        })
        .and_then(|n| i32::try_from(n).ok())
}

/// Processes a single probe network-device poll report end-to-end (`#14428` Finding 3).
#[allow(clippy::too_many_arguments)]
pub async fn process_network_device_poll(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    evaluator: &PgMonitorEvaluator,
    probe_id: Uuid,
    mut report: Value,
    received_at: DateTime<Utc>,
    _probe_capabilities: Option<&Value>,
) -> Result<NetworkDevicePollResult, EvaluationError> {
    let mut result = NetworkDevicePollResult::default();
    let Some(device_id) = stored_id(
        report
            .get("networkDeviceId")
            .or_else(|| report.get("deviceId")),
    )
    .and_then(|s| Uuid::parse_str(&s).ok()) else {
        return Ok(result);
    };
    result.device_id = Some(device_id);

    let Some(dev_row) = sqlx::query(
        r#"SELECT "projectId", "name", "hostname", "siteId", "lastWalkLog",
                  "lastPollReceivedAt", "monitoringMethod", "snmpTables",
                  "oidTemplateId", "snmpTableSnapshot", "transceiverSnapshot",
                  "lldpNeighbors", "cdpNeighbors"
           FROM "NetworkDevice"
           WHERE "_id" = $1 AND "probeId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(device_id)
    .bind(probe_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(result);
    };

    let project_id: Uuid = dev_row.try_get("projectId")?;
    let device_name: String = dev_row
        .try_get::<Option<String>, _>("name")?
        .unwrap_or_default();
    let device_hostname: String = dev_row
        .try_get::<Option<String>, _>("hostname")?
        .unwrap_or_default();
    let site_id: Option<Uuid> = dev_row.try_get("siteId")?;
    let prev_walk_log: Option<Value> = dev_row.try_get("lastWalkLog")?;
    let last_poll_received: Option<DateTime<Utc>> = dev_row.try_get("lastPollReceivedAt")?;
    let monitoring_method: Option<String> = dev_row.try_get("monitoringMethod")?;
    let device_snmp_tables: Option<Value> = dev_row.try_get("snmpTables")?;
    let oid_template_id: Option<Uuid> = dev_row.try_get("oidTemplateId")?;
    let prev_table_snapshot: Option<Value> = dev_row.try_get("snmpTableSnapshot")?;
    let prev_transceiver_snapshot: Option<Value> = dev_row.try_get("transceiverSnapshot")?;
    let prev_lldp: Option<Value> = dev_row.try_get("lldpNeighbors")?;
    let prev_cdp: Option<Value> = dev_row.try_get("cdpNeighbors")?;

    let is_monitor_only = monitoring_method
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("Monitor"));
    let is_out_of_order = last_poll_received.is_some_and(|prev| prev > received_at);

    let poll_mode = report
        .get("pollMode")
        .and_then(Value::as_str)
        .unwrap_or("snmp")
        .to_ascii_lowercase();

    // 1. Server-side rates, table materialization, and transceiver merge on snmpResponse.
    let mut merged_table_snapshot: Option<Value> = None;
    let mut merged_transceiver_snapshot: Option<Value> = None;
    let mut new_walk_log: Option<Value> = None;

    if let Some(snmp_val) = report.get_mut("snmpResponse").filter(|v| v.is_object()) {
        attach_interface_rates(snmp_val, prev_walk_log.as_ref(), received_at);
        attach_oid_rates(snmp_val, prev_walk_log.as_ref(), received_at);
        new_walk_log = Some(build_rate_baseline_walk_log(
            snmp_val,
            prev_walk_log.as_ref(),
            received_at,
        ));

        let table_defs = resolve_effective_tables(
            pool,
            project_id,
            oid_template_id,
            device_snmp_tables.as_ref(),
        )
        .await;
        if !table_defs.is_empty() {
            let snaps = materialize_table_snapshots(&table_defs, snmp_val);
            if !snaps.is_empty() {
                let merged = merge_table_snapshots(&snaps, prev_table_snapshot.as_ref());
                if let Some(obj) = snmp_val.as_object_mut() {
                    obj.insert("tables".to_string(), Value::Array(snaps));
                }
                merged_table_snapshot = Some(merged);
            }
        }

        let has_transceivers = snmp_val
            .get("transceiverResults")
            .or_else(|| snmp_val.get("transceivers"))
            .and_then(Value::as_array)
            .is_some()
            || prev_transceiver_snapshot.is_some();
        if has_transceivers {
            let merged_tx = merge_transceiver_snapshot(
                snmp_val,
                prev_transceiver_snapshot.as_ref(),
                received_at,
            );
            merged_transceiver_snapshot = Some(merged_tx);
        }
    }

    // 2. Reachability & top-level `isOnline` / `responseTimeInMs` / `isTimeout`.
    let ping = report.get("pingResponse").filter(|v| v.is_object());
    let snmp = report.get("snmpResponse").filter(|v| v.is_object());
    let ping_online = ping.and_then(|p| {
        p.get("isReachable")
            .and_then(Value::as_bool)
            .or_else(|| p.get("isOnline").and_then(Value::as_bool))
            .or_else(|| finite_f64(p.get("packetLossPercent")).map(|l| l < 100.0))
    });
    let snmp_online = snmp.and_then(|s| s.get("isOnline").and_then(Value::as_bool));
    let is_online = report
        .get("isOnline")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| ping_online == Some(true) || snmp_online == Some(true));
    let snmp_response_time_ms = snmp.and_then(|s| finite_f64(s.get("responseTimeInMs")));
    let snmp_is_timeout = snmp.and_then(|s| s.get("isTimeout").and_then(Value::as_bool));

    // 3. Upsert NetworkInterface & compute accurate counts + unmonitored pruning.
    let mut unmonitored_indexes: HashSet<i32> = HashSet::new();
    let mut interfaces_total: Option<i32> = None;
    let mut interfaces_up: Option<i32> = None;
    let mut interfaces_down: Option<i32> = None;

    if poll_mode != "ping" && snmp_online == Some(true) {
        if let Some(ifaces) = snmp
            .and_then(|s| s.get("interfaces"))
            .and_then(Value::as_array)
        {
            if !ifaces.is_empty() {
                let mut up_cnt = 0i32;
                let mut down_cnt = 0i32;
                for iface in ifaces {
                    let admin = iface_admin_up(iface);
                    let oper = iface_oper_up(iface);
                    if admin && oper {
                        up_cnt += 1;
                    } else if admin && !oper {
                        down_cnt += 1;
                    }
                }
                interfaces_total = Some(i32::try_from(ifaces.len()).unwrap_or(i32::MAX));
                interfaces_up = Some(up_cnt);
                interfaces_down = Some(down_cnt);

                if !is_out_of_order && !is_monitor_only {
                    let (upserted, unmon) =
                        upsert_network_interfaces(pool, project_id, device_id, ifaces, received_at)
                            .await;
                    result.interfaces_upserted = upserted;
                    unmonitored_indexes = unmon;
                }
            }
        }
    }

    // Also load any unmonitored interface indexes even if upsert skipped.
    if unmonitored_indexes.is_empty() {
        if let Ok(rows) = sqlx::query_scalar::<_, i32>(
            r#"SELECT "interfaceIndex" FROM "NetworkInterface"
               WHERE "networkDeviceId" = $1
                 AND "deletedAt" IS NULL
                 AND "isMonitored" = FALSE"#,
        )
        .bind(device_id)
        .fetch_all(pool)
        .await
        {
            unmonitored_indexes.extend(rows);
        }
    }

    // 4. CAS Inventory Sync on `NetworkDevice`.
    if is_monitor_only {
        result.skipped_monitor_only = true;
    } else if is_out_of_order {
        result.skipped_out_of_order = true;
    } else {
        let sys_info = snmp
            .and_then(|s| s.get("systemInfo"))
            .and_then(Value::as_object);
        let ent_info = snmp
            .and_then(|s| s.get("entityInfo"))
            .and_then(Value::as_object);

        let sys_field = |key: &str, max_len: usize| -> Option<String> {
            truncate_str(
                sys_info
                    .and_then(|si| si.get(key))
                    .or_else(|| snmp.and_then(|s| s.get(key)))
                    .and_then(Value::as_str),
                max_len,
            )
        };
        let sys_descr = sys_field("sysDescr", 500);
        let sys_name = sys_field("sysName", 100);
        let sys_object_id = sys_field("sysObjectId", 100);
        let sys_location = sys_field("sysLocation", 100);
        let sys_contact = sys_field("sysContact", 100);
        let snmp_engine_id = sys_field("snmpEngineId", 100).map(|s| s.to_ascii_uppercase());
        let last_rebooted_at = sys_info
            .and_then(|si| finite_f64(si.get("sysUpTimeSeconds")))
            .or_else(|| snmp.and_then(|s| finite_f64(s.get("sysUpTimeSeconds"))))
            .filter(|&secs| secs > 0.0)
            .map(|secs| received_at - ChronoDuration::seconds(secs.round() as i64));

        let vendor = truncate_str(
            ent_info
                .and_then(|e| e.get("manufacturer").or_else(|| e.get("vendor")))
                .and_then(Value::as_str),
            100,
        );
        let device_model = truncate_str(
            ent_info
                .and_then(|e| e.get("modelName").or_else(|| e.get("deviceModel")))
                .and_then(Value::as_str),
            100,
        );
        let serial_number = truncate_str(
            ent_info
                .and_then(|e| e.get("serialNumber"))
                .and_then(Value::as_str),
            100,
        );
        let firmware_version = truncate_str(
            ent_info
                .and_then(|e| e.get("firmwareVersion"))
                .and_then(Value::as_str),
            100,
        );
        let software_version = truncate_str(
            ent_info
                .and_then(|e| e.get("softwareVersion"))
                .and_then(Value::as_str),
            100,
        );

        let lldp_neighbors: Option<Value> = snmp
            .and_then(|s| s.get("lldpNeighbors"))
            .and_then(Value::as_array)
            .map(|arr| Value::Array(arr.iter().take(MAX_NEIGHBORS).cloned().collect()));
        let cdp_neighbors: Option<Value> = snmp
            .and_then(|s| s.get("cdpNeighbors"))
            .and_then(Value::as_array)
            .map(|arr| Value::Array(arr.iter().take(MAX_NEIGHBORS).cloned().collect()));

        let is_snmp_reachable: Option<bool> = if poll_mode == "ping" {
            None
        } else {
            snmp_online
        };
        let last_seen_at: Option<DateTime<Utc>> = is_online.then_some(received_at);
        let last_snmp_seen_at: Option<DateTime<Utc>> =
            (is_snmp_reachable == Some(true)).then_some(received_at);

        let cas = sqlx::query(
            r#"UPDATE "NetworkDevice"
               SET "lastPolledAt" = $3,
                   "lastPollReceivedAt" = $3,
                   "isReachable" = $4,
                   "isSnmpReachable" = CASE WHEN $5::boolean THEN NULL ELSE COALESCE($6, "isSnmpReachable") END,
                   "lastSeenAt" = COALESCE($7, "lastSeenAt"),
                   "lastSnmpSeenAt" = COALESCE($8, "lastSnmpSeenAt"),
                   "interfacesTotal" = CASE WHEN $5::boolean THEN NULL ELSE COALESCE($9, "interfacesTotal") END,
                   "interfacesUp" = CASE WHEN $5::boolean THEN NULL ELSE COALESCE($10, "interfacesUp") END,
                   "interfacesDown" = CASE WHEN $5::boolean THEN NULL ELSE COALESCE($11, "interfacesDown") END,
                   "sysDescr" = COALESCE($12, "sysDescr"),
                   "sysName" = COALESCE($13, "sysName"),
                   "sysObjectId" = COALESCE($14, "sysObjectId"),
                   "sysLocation" = COALESCE($15, "sysLocation"),
                   "sysContact" = COALESCE($16, "sysContact"),
                   "snmpEngineId" = COALESCE($17, "snmpEngineId"),
                   "lastRebootedAt" = COALESCE($18, "lastRebootedAt"),
                   "vendor" = COALESCE($19, "vendor"),
                   "deviceModel" = COALESCE($20, "deviceModel"),
                   "serialNumber" = COALESCE($21, "serialNumber"),
                   "firmwareVersion" = COALESCE($22, "firmwareVersion"),
                   "softwareVersion" = COALESCE($23, "softwareVersion"),
                   "lldpNeighbors" = CASE WHEN $24::jsonb IS NOT NULL THEN $24 ELSE "lldpNeighbors" END,
                   "cdpNeighbors" = CASE WHEN $25::jsonb IS NOT NULL THEN $25 ELSE "cdpNeighbors" END,
                   "lastWalkLog" = COALESCE($26, "lastWalkLog"),
                   "snmpTableSnapshot" = COALESCE($27, "snmpTableSnapshot"),
                   "transceiverSnapshot" = COALESCE($28, "transceiverSnapshot"),
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "deletedAt" IS NULL
                 AND ("lastPollReceivedAt" IS NULL OR "lastPollReceivedAt" <= $3)"#,
        )
        .bind(device_id)
        .bind(probe_id)
        .bind(received_at)
        .bind(is_online)
        .bind(poll_mode == "ping")
        .bind(is_snmp_reachable)
        .bind(last_seen_at)
        .bind(last_snmp_seen_at)
        .bind(interfaces_total)
        .bind(interfaces_up)
        .bind(interfaces_down)
        .bind(sys_descr)
        .bind(sys_name)
        .bind(sys_object_id)
        .bind(sys_location)
        .bind(sys_contact)
        .bind(snmp_engine_id)
        .bind(last_rebooted_at)
        .bind(vendor)
        .bind(device_model)
        .bind(serial_number)
        .bind(firmware_version)
        .bind(software_version)
        .bind(&lldp_neighbors)
        .bind(&cdp_neighbors)
        .bind(&new_walk_log)
        .bind(&merged_table_snapshot)
        .bind(&merged_transceiver_snapshot)
        .execute(pool)
        .await?;

        if cas.rows_affected() > 0 {
            result.inventory_updated = true;
            // What the device answered is what its maker is worked out of.
            if last_snmp_seen_at.is_some() {
                if let Err(err) = refresh_manufacturer(pool, &[device_id]).await {
                    tracing::error!(
                        "The maker of network device {device_id} was not worked out again after its poll: {err}"
                    );
                }
            }

            // 5. NetworkEndpoint upsert & CAS ARP MAC learning.
            if let Some(snmp_ref) = snmp {
                let effective_lldp = lldp_neighbors.as_ref().or(prev_lldp.as_ref());
                let effective_cdp = cdp_neighbors.as_ref().or(prev_cdp.as_ref());
                result.endpoints_upserted = upsert_network_endpoints_and_learn_mac(
                    pool,
                    project_id,
                    device_id,
                    &device_hostname,
                    site_id,
                    snmp_ref,
                    effective_lldp,
                    effective_cdp,
                    received_at,
                )
                .await;
            }
        } else {
            result.skipped_out_of_order = true;
        }
    }

    // 6. Prune unmonitored interfaces/transceivers BEFORE ClickHouse metrics & criteria evaluation.
    if !unmonitored_indexes.is_empty() {
        if let Some(snmp_obj) = report
            .get_mut("snmpResponse")
            .and_then(Value::as_object_mut)
        {
            if let Some(ifaces) = snmp_obj.get_mut("interfaces").and_then(Value::as_array_mut) {
                ifaces.retain(|i| {
                    iface_index(i).is_none_or(|idx| !unmonitored_indexes.contains(&idx))
                });
            }
            if let Some(txs) = snmp_obj
                .get_mut("transceivers")
                .and_then(Value::as_array_mut)
            {
                txs.retain(|t| {
                    iface_index(t).is_none_or(|idx| !unmonitored_indexes.contains(&idx))
                });
            }
        }
    }

    // 7. Write ClickHouse `MetricItemV3` rows (`save_walk_metrics`).
    if let Some(ch) = clickhouse {
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(pool, received_at)
            .await;
        let points = build_walk_metric_points(
            project_id,
            device_id,
            &device_name,
            probe_id,
            is_online,
            &report,
            received_at,
            retention_days,
        );
        if !points.is_empty() {
            let ndjson = serialize_metric_points_ndjson(&points);
            if let Err(err) = ch
                .insert_json_each_row_bytes("MetricItemV3", ndjson.as_bytes())
                .await
            {
                tracing::warn!(
                    device_id = %device_id,
                    point_count = points.len(),
                    error = %err,
                    "failed to write network device walk metrics to ClickHouse"
                );
            } else {
                result.metric_points_written = points.len();
            }
        }
    }

    // Strip raw `transceiverResults` before monitor fan-out (keeping merged `transceivers`).
    if let Some(snmp_obj) = report
        .get_mut("snmpResponse")
        .and_then(Value::as_object_mut)
    {
        snmp_obj.remove("transceiverResults");
    }

    // 8. Monitor fan-out with top-level `isOnline`, `responseTimeInMs` (SNMP only), `isTimeout`.
    let monitor_ids = find_monitors_for_network_device(pool, project_id, device_id).await?;
    for monitor_id in monitor_ids {
        let mut eval_payload = json!({
            "monitorId": monitor_id.to_string(),
            "projectId": project_id.to_string(),
            "probeId": probe_id.to_string(),
            "networkDeviceId": device_id.to_string(),
            "isOnline": is_online,
            "monitoredAt": received_at.to_rfc3339(),
        });
        if let Some(obj) = eval_payload.as_object_mut() {
            if let Some(rt) = snmp_response_time_ms {
                obj.insert("responseTimeInMs".to_string(), json!(rt));
            }
            if let Some(to) = snmp_is_timeout {
                obj.insert("isTimeout".to_string(), Value::Bool(to));
            }
            if let Some(p) = report.get("pingResponse") {
                obj.insert("pingResponse".to_string(), p.clone());
            }
            if let Some(s) = report.get("snmpResponse") {
                obj.insert("snmpResponse".to_string(), s.clone());
            }
            if let Some(fc) = report.get("failureCause") {
                obj.insert("failureCause".to_string(), fc.clone());
            }
        }
        match evaluator
            .evaluate_network_device(&eval_payload, received_at)
            .await
        {
            Ok(_) => result.monitors_evaluated += 1,
            Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
            Err(err) => {
                tracing::warn!(
                    monitor_id = %monitor_id,
                    device_id = %device_id,
                    error = %err,
                    "network device poll monitor evaluation failed"
                );
            }
        }
    }

    Ok(result)
}

async fn upsert_network_interfaces(
    pool: &PgPool,
    project_id: Uuid,
    device_id: Uuid,
    ifaces: &[Value],
    received_at: DateTime<Utc>,
) -> (usize, HashSet<i32>) {
    let mut existing: HashMap<i32, (Uuid, bool)> = HashMap::new();
    if let Ok(rows) = sqlx::query(
        r#"SELECT "_id", "interfaceIndex", COALESCE("isMonitored", TRUE) AS "isMonitored"
           FROM "NetworkInterface"
           WHERE "networkDeviceId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(device_id)
    .fetch_all(pool)
    .await
    {
        for r in rows {
            if let (Ok(id), Ok(idx), Ok(mon)) = (
                r.try_get::<Uuid, _>("_id"),
                r.try_get::<i32, _>("interfaceIndex"),
                r.try_get::<bool, _>("isMonitored"),
            ) {
                existing.insert(idx, (id, mon));
            }
        }
    }

    let mut upserted = 0usize;
    let mut unmonitored = HashSet::new();
    for (&idx, &(_, mon)) in &existing {
        if !mon {
            unmonitored.insert(idx);
        }
    }

    for iface in ifaces {
        let Some(idx) = iface_index(iface) else {
            continue;
        };
        let name = truncate_str(iface.get("name").and_then(Value::as_str), 100)
            .unwrap_or_else(|| format!("ifIndex-{idx}"));
        let alias = truncate_str(iface.get("alias").and_then(Value::as_str), 100);
        let admin_up = iface_admin_up(iface);
        let oper_up = iface_oper_up(iface);
        let speed_mbps = finite_f64(iface.get("speedInBitsPerSecond"))
            .or_else(|| finite_f64(iface.get("speed")))
            .map(|bps| bps / 1_000_000.0);
        let in_rate_mbps = finite_f64(iface.get("inBitsPerSecond")).map(|bps| bps / 1_000_000.0);
        let out_rate_mbps = finite_f64(iface.get("outBitsPerSecond")).map(|bps| bps / 1_000_000.0);
        let util_pct = finite_f64(iface.get("utilizationPercent"));
        let err_ps = finite_f64(iface.get("errorsPerSecond"));
        let mac = iface
            .get("macAddress")
            .and_then(Value::as_str)
            .and_then(normalize_mac);
        let if_type: Option<i32> = iface
            .get("interfaceType")
            .or_else(|| iface.get("type"))
            .and_then(|v| {
                v.as_i64()
                    .and_then(|n| i32::try_from(n).ok())
                    .or_else(|| v.as_str()?.trim().parse::<i32>().ok())
            });
        let fc_port_type = truncate_str(
            iface
                .pointer("/fibreChannel/portType")
                .or_else(|| iface.get("fibreChannelPortType"))
                .and_then(Value::as_str),
            100,
        );
        let down_reason = truncate_str(iface.get("downReason").and_then(Value::as_str), 100);

        let res = if let Some(&(row_id, _)) = existing.get(&idx) {
            sqlx::query(
                r#"UPDATE "NetworkInterface"
                   SET "name" = $2,
                       "alias" = $3,
                       "isAdministrativelyUp" = $4,
                       "isOperationallyUp" = $5,
                       "speedInMbps" = ($6::double precision)::numeric,
                       "inRateMbps" = ($7::double precision)::numeric,
                       "outRateMbps" = ($8::double precision)::numeric,
                       "utilizationPercent" = ($9::double precision)::numeric,
                       "errorsPerSecond" = ($10::double precision)::numeric,
                       "macAddress" = COALESCE($11, "macAddress"),
                       "interfaceType" = COALESCE($12, "interfaceType"),
                       "fibreChannelPortType" = COALESCE($13, "fibreChannelPortType"),
                       "downReason" = $14,
                       "lastSeenAt" = $15,
                       "updatedAt" = CURRENT_TIMESTAMP
                   WHERE "_id" = $1"#,
            )
            .bind(row_id)
            .bind(&name)
            .bind(&alias)
            .bind(admin_up)
            .bind(oper_up)
            .bind(speed_mbps)
            .bind(in_rate_mbps)
            .bind(out_rate_mbps)
            .bind(util_pct)
            .bind(err_ps)
            .bind(&mac)
            .bind(if_type)
            .bind(&fc_port_type)
            .bind(&down_reason)
            .bind(received_at)
            .execute(pool)
            .await
        } else {
            let new_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "NetworkInterface"
                   ("_id", "version", "projectId", "networkDeviceId", "interfaceIndex", "name", "alias",
                    "isMonitored", "isAdministrativelyUp", "isOperationallyUp",
                    "speedInMbps", "inRateMbps", "outRateMbps", "utilizationPercent",
                    "errorsPerSecond", "macAddress", "interfaceType", "fibreChannelPortType",
                    "downReason", "lastSeenAt", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, TRUE, $7, $8,
                           ($9::double precision)::numeric, ($10::double precision)::numeric,
                           ($11::double precision)::numeric, ($12::double precision)::numeric,
                           ($13::double precision)::numeric, $14, $15, $16, $17, $18,
                           CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)"#,
            )
            .bind(new_id)
            .bind(project_id)
            .bind(device_id)
            .bind(idx)
            .bind(&name)
            .bind(&alias)
            .bind(admin_up)
            .bind(oper_up)
            .bind(speed_mbps)
            .bind(in_rate_mbps)
            .bind(out_rate_mbps)
            .bind(util_pct)
            .bind(err_ps)
            .bind(&mac)
            .bind(if_type)
            .bind(&fc_port_type)
            .bind(&down_reason)
            .bind(received_at)
            .execute(pool)
            .await
        };

        match res {
            Ok(_) => upserted += 1,
            Err(err) => {
                tracing::warn!(
                    device_id = %device_id,
                    interface_index = idx,
                    error = %err,
                    "failed to upsert NetworkInterface row"
                );
            }
        }
    }

    (upserted, unmonitored)
}

#[allow(clippy::too_many_arguments)]
async fn upsert_network_endpoints_and_learn_mac(
    pool: &PgPool,
    project_id: Uuid,
    device_id: Uuid,
    device_hostname: &str,
    site_id: Option<Uuid>,
    snmp: &Value,
    lldp: Option<&Value>,
    cdp: Option<&Value>,
    received_at: DateTime<Utc>,
) -> usize {
    let arp_entries = snmp
        .get("arpEntries")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let fdb_entries = snmp
        .get("fdbEntries")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if arp_entries.is_empty() && fdb_entries.is_empty() {
        return 0;
    }

    // Build own MAC set + interface name map + LLDP/CDP uplink index set.
    let mut own_macs: HashSet<String> = HashSet::new();
    let mut iface_names: HashMap<i32, String> = HashMap::new();
    if let Some(ifaces) = snmp.get("interfaces").and_then(Value::as_array) {
        for iface in ifaces {
            if let Some(idx) = iface_index(iface) {
                if let Some(n) = iface.get("name").and_then(Value::as_str) {
                    iface_names.insert(idx, n.to_string());
                }
            }
            if let Some(mac) = iface
                .get("macAddress")
                .and_then(Value::as_str)
                .and_then(normalize_mac)
            {
                own_macs.insert(mac);
            }
        }
    }

    let mut uplink_indexes: HashSet<i32> = HashSet::new();
    let mut uplink_names: HashSet<String> = HashSet::new();
    if let Some(arr) = lldp.and_then(Value::as_array) {
        for n in arr {
            if let Some(p) = n
                .get("localPortNum")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
            {
                uplink_indexes.insert(p);
            }
            if let Some(pn) = n.get("localPortName").and_then(Value::as_str) {
                uplink_names.insert(pn.to_ascii_lowercase());
            }
        }
    }
    if let Some(arr) = cdp.and_then(Value::as_array) {
        for n in arr {
            if let Some(p) = n
                .get("localInterfaceIndex")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
            {
                uplink_indexes.insert(p);
            }
            if let Some(pn) = n.get("localInterfaceName").and_then(Value::as_str) {
                uplink_names.insert(pn.to_ascii_lowercase());
            }
        }
    }

    // Map MAC -> IP from ARP + learn MAC for matching NetworkDevice hostnames in project.
    let mut ip_by_mac: HashMap<String, String> = HashMap::new();
    let mut mac_by_ip: HashMap<String, String> = HashMap::new();
    for arp in arp_entries {
        let Some(mac) = arp
            .get("macAddress")
            .and_then(Value::as_str)
            .and_then(normalize_mac)
        else {
            continue;
        };
        let ip =
            canonicalize_ip_or_host(arp.get("ipAddress").and_then(Value::as_str).unwrap_or(""));
        if !ip.is_empty() {
            ip_by_mac.entry(mac.clone()).or_insert_with(|| ip.clone());
            mac_by_ip.entry(ip).or_insert(mac);
        }
    }

    // CAS ARP MAC learning onto project NetworkDevices (`WHERE macAddress IS NULL OR isMacAddressLearned = TRUE`).
    let device_canon = canonicalize_ip_or_host(device_hostname);
    for (ip, mac) in &mac_by_ip {
        if *ip == device_canon {
            continue;
        }
        let _ = sqlx::query(
            r#"UPDATE "NetworkDevice"
               SET "macAddress" = $3,
                   "isMacAddressLearned" = TRUE,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND LOWER(TRIM("hostname")) = LOWER($2)
                 AND ("macAddress" IS NULL OR "isMacAddressLearned" = TRUE)"#,
        )
        .bind(project_id)
        .bind(ip)
        .bind(mac)
        .execute(pool)
        .await;
    }

    // Upsert non-uplink, non-self FDB endpoints (plus ARP-only endpoints when FDB empty).
    let mut seen_macs: HashSet<String> = HashSet::new();
    let mut upserted = 0usize;

    for fdb in fdb_entries {
        let Some(mac) = fdb
            .get("macAddress")
            .and_then(Value::as_str)
            .and_then(normalize_mac)
        else {
            continue;
        };
        if own_macs.contains(&mac) || !seen_macs.insert(mac.clone()) {
            continue;
        }
        let if_idx = fdb
            .get("interfaceIndex")
            .or_else(|| fdb.get("bridgePort"))
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok());
        if let Some(idx) = if_idx {
            if uplink_indexes.contains(&idx) {
                continue;
            }
            if let Some(name) = iface_names.get(&idx) {
                if uplink_names.contains(&name.to_ascii_lowercase()) {
                    continue;
                }
            }
        }
        let port_name = if_idx.and_then(|idx| iface_names.get(&idx).cloned());
        let vlan_id = fdb
            .get("vlanId")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok());
        let ip = ip_by_mac.get(&mac).cloned();
        if upsert_one_endpoint(
            pool,
            project_id,
            &mac,
            ip.as_deref(),
            Some(device_id),
            if_idx,
            port_name.as_deref(),
            vlan_id,
            site_id,
            "fdb",
            received_at,
        )
        .await
        {
            upserted += 1;
        }
    }

    for (mac, ip) in &ip_by_mac {
        if own_macs.contains(mac) || !seen_macs.insert(mac.clone()) {
            continue;
        }
        if upsert_one_endpoint(
            pool,
            project_id,
            mac,
            Some(ip.as_str()),
            Some(device_id),
            None,
            None,
            None,
            site_id,
            "arp",
            received_at,
        )
        .await
        {
            upserted += 1;
        }
    }

    upserted
}

#[allow(clippy::too_many_arguments)]
async fn upsert_one_endpoint(
    pool: &PgPool,
    project_id: Uuid,
    mac: &str,
    ip: Option<&str>,
    device_id: Option<Uuid>,
    interface_index: Option<i32>,
    port_name: Option<&str>,
    vlan_id: Option<i32>,
    site_id: Option<Uuid>,
    source: &str,
    seen_at: DateTime<Utc>,
) -> bool {
    let existing_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkEndpoint"
           WHERE "projectId" = $1 AND LOWER("macAddress") = LOWER($2) AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(mac)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let res = if let Some(eid) = existing_id {
        sqlx::query(
            r#"UPDATE "NetworkEndpoint"
               SET "ipAddress" = COALESCE($2, "ipAddress"),
                   "attachedNetworkDeviceId" = COALESCE($3, "attachedNetworkDeviceId"),
                   "attachedInterfaceIndex" = COALESCE($4, "attachedInterfaceIndex"),
                   "attachedPortName" = COALESCE($5, "attachedPortName"),
                   "vlanId" = COALESCE($6, "vlanId"),
                   "siteId" = COALESCE($7, "siteId"),
                   "attachmentSource" = $8,
                   "lastSeenAt" = $9,
                   "attachmentSeenAt" = $9,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1"#,
        )
        .bind(eid)
        .bind(ip)
        .bind(device_id)
        .bind(interface_index)
        .bind(port_name)
        .bind(vlan_id)
        .bind(site_id)
        .bind(source)
        .bind(seen_at)
        .execute(pool)
        .await
    } else {
        sqlx::query(
            r#"INSERT INTO "NetworkEndpoint"
               ("_id", "version", "projectId", "macAddress", "ipAddress", "attachedNetworkDeviceId",
                "attachedInterfaceIndex", "attachedPortName", "vlanId", "siteId",
                "attachmentSource", "firstSeenAt", "lastSeenAt", "attachmentSeenAt",
                "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11, $11, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(mac)
        .bind(ip)
        .bind(device_id)
        .bind(interface_index)
        .bind(port_name)
        .bind(vlan_id)
        .bind(site_id)
        .bind(source)
        .bind(seen_at)
        .execute(pool)
        .await
    };
    res.is_ok()
}

/// Builds ClickHouse `MetricItemV3` points (`primaryEntityType = "NetworkDevice"`) for one
/// processed network-device poll (`save_walk_metrics`).
#[allow(clippy::too_many_arguments)]
pub fn build_walk_metric_points(
    project_id: Uuid,
    device_id: Uuid,
    device_name: &str,
    probe_id: Uuid,
    is_online: bool,
    report: &Value,
    time: DateTime<Utc>,
    retention_days: i64,
) -> Vec<MonitorMetricPoint> {
    let mut base = BTreeMap::new();
    base.insert("projectId".to_string(), project_id.to_string());
    base.insert("networkDeviceId".to_string(), device_id.to_string());
    base.insert("probeId".to_string(), probe_id.to_string());
    if !device_name.trim().is_empty() {
        base.insert("deviceName".to_string(), device_name.trim().to_string());
    }

    let mut points = Vec::new();
    let push_pt =
        |points: &mut Vec<MonitorMetricPoint>, name: &str, value: f64, extra: &[(&str, String)]| {
            if !value.is_finite() {
                return;
            }
            let mut attrs = base.clone();
            for (k, v) in extra {
                if !v.is_empty() {
                    attrs.insert((*k).to_string(), v.clone());
                }
            }
            points.push(MonitorMetricPoint {
                project_id,
                primary_entity_id: device_id,
                primary_entity_type: "NetworkDevice",
                name: name.to_string(),
                point_type: "Sum",
                time,
                value,
                attributes: attrs,
                monitor_step_id: None,
                retention_days,
            });
        };

    push_pt(
        &mut points,
        names::ONLINE,
        if is_online { 1.0 } else { 0.0 },
        &[],
    );

    if let Some(ping) = report.get("pingResponse").filter(|v| v.is_object()) {
        if let Some(rtt) = finite_f64(ping.get("avgRoundTripTimeInMs")) {
            push_pt(&mut points, names::PING_ROUND_TRIP_TIME, rtt, &[]);
        }
        if let Some(loss) = finite_f64(ping.get("packetLossPercent")) {
            push_pt(&mut points, names::PING_PACKET_LOSS_PERCENT, loss, &[]);
        }
        if let Some(jit) = finite_f64(ping.get("jitterInMs")) {
            push_pt(&mut points, names::PING_JITTER, jit, &[]);
        }
    }

    if let Some(snmp) = report.get("snmpResponse").filter(|v| v.is_object()) {
        if let Some(rt) = finite_f64(snmp.get("responseTimeInMs")) {
            push_pt(&mut points, names::RESPONSE_TIME, rt, &[]);
        }

        // Interfaces (cap 200) & Fibre Channel rates (cap 4096).
        let mut fc_emitted = 0usize;
        if let Some(ifaces) = snmp.get("interfaces").and_then(Value::as_array) {
            for iface in ifaces.iter().take(MAX_INTERFACE_METRICS) {
                let Some(idx) = iface_index(iface) else {
                    continue;
                };
                let if_name = iface
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let extra = [
                    ("interfaceIndex", idx.to_string()),
                    ("interfaceName", if_name.clone()),
                ];
                push_pt(
                    &mut points,
                    names::SNMP_INTERFACE_OPER_STATUS,
                    if iface_oper_up(iface) { 1.0 } else { 0.0 },
                    &extra,
                );
                if let Some(v) = finite_f64(iface.get("inBitsPerSecond")) {
                    push_pt(&mut points, names::SNMP_INTERFACE_IN_BPS, v, &extra);
                }
                if let Some(v) = finite_f64(iface.get("outBitsPerSecond")) {
                    push_pt(&mut points, names::SNMP_INTERFACE_OUT_BPS, v, &extra);
                }
                if let Some(v) = finite_f64(iface.get("utilizationPercent")) {
                    push_pt(&mut points, names::SNMP_INTERFACE_UTILIZATION, v, &extra);
                }
                if let Some(v) = finite_f64(iface.get("errorsPerSecond")) {
                    push_pt(&mut points, names::SNMP_INTERFACE_ERRORS, v, &extra);
                }
                if let Some(rates) = iface
                    .pointer("/fibreChannel/ratesPerSecond")
                    .and_then(Value::as_object)
                {
                    for counter in FIBRE_CHANNEL_COUNTERS {
                        if fc_emitted >= MAX_FC_METRICS {
                            break;
                        }
                        if let Some(v) = finite_f64(rates.get(counter)) {
                            push_pt(
                                &mut points,
                                names::SNMP_INTERFACE_FC_PER_SECOND,
                                v,
                                &[
                                    ("interfaceIndex", idx.to_string()),
                                    ("interfaceName", if_name.clone()),
                                    ("fibreChannelCounter", counter.to_string()),
                                ],
                            );
                            fc_emitted += 1;
                        }
                    }
                }
            }
        }

        // Numeric OIDs (cap 200).
        if let Some(oids) = snmp.get("oidResponses").and_then(Value::as_array) {
            for resp in oids.iter().take(MAX_OID_METRICS) {
                let Some(val) = finite_f64(resp.get("value")) else {
                    continue;
                };
                let oid = resp
                    .get("oid")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let oid_name = resp
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                push_pt(
                    &mut points,
                    names::SNMP_OID_VALUE,
                    val,
                    &[("oid", oid), ("oidName", oid_name)],
                );
            }
        }

        // Numeric table cells (cap 1000).
        let mut table_emitted = 0usize;
        if let Some(tables) = snmp.get("tables").and_then(Value::as_array) {
            for tbl in tables {
                let tkey = tbl.get("key").and_then(Value::as_str).unwrap_or("");
                let tname = tbl.get("name").and_then(Value::as_str).unwrap_or(tkey);
                let mut col_names: HashMap<String, String> = HashMap::new();
                if let Some(cols) = tbl.get("columns").and_then(Value::as_array) {
                    for c in cols {
                        if let Some(oid) = c.get("oid").and_then(Value::as_str) {
                            let cname = c.get("name").and_then(Value::as_str).unwrap_or(oid);
                            col_names.insert(oid.to_string(), cname.to_string());
                        }
                    }
                }
                if let Some(rows) = tbl.get("rows").and_then(Value::as_array) {
                    for row in rows {
                        let ridx = row.get("index").and_then(Value::as_str).unwrap_or("");
                        let rlbl = row.get("label").and_then(Value::as_str).unwrap_or(ridx);
                        if let Some(cells) = row.get("cells").and_then(Value::as_object) {
                            for (coid, cell) in cells {
                                if table_emitted >= MAX_TABLE_METRICS {
                                    break;
                                }
                                if let Some(n) = finite_f64(cell.get("numeric")) {
                                    let cname = col_names
                                        .get(coid)
                                        .cloned()
                                        .unwrap_or_else(|| coid.clone());
                                    push_pt(
                                        &mut points,
                                        names::SNMP_TABLE_VALUE,
                                        n,
                                        &[
                                            ("tableKey", tkey.to_string()),
                                            ("tableName", tname.to_string()),
                                            ("columnName", cname),
                                            ("columnOid", coid.clone()),
                                            ("rowLabel", rlbl.to_string()),
                                            ("rowIndex", ridx.to_string()),
                                        ],
                                    );
                                    table_emitted += 1;
                                }
                            }
                        }
                    }
                }
            }
        }

        // Transceiver DOM readings (cap 2048).
        let mut tx_emitted = 0usize;
        if let Some(txs) = snmp.get("transceivers").and_then(Value::as_array) {
            for tx in txs {
                if tx.get("isPresent") != Some(&Value::Bool(true)) {
                    continue;
                }
                let idx_str = iface_index(tx).map(|i| i.to_string()).unwrap_or_default();
                let if_name = tx
                    .get("interfaceName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let Some(meas) = tx.get("measurements").and_then(Value::as_object) else {
                    continue;
                };
                for (kind, metric_name) in [
                    ("temperature", names::SNMP_TRANSCEIVER_TEMPERATURE),
                    ("voltage", names::SNMP_TRANSCEIVER_VOLTAGE),
                    ("biasCurrent", names::SNMP_TRANSCEIVER_BIAS_CURRENT),
                    ("txPower", names::SNMP_TRANSCEIVER_TX_POWER),
                    ("rxPower", names::SNMP_TRANSCEIVER_RX_POWER),
                ] {
                    if let Some(readings) = meas
                        .get(kind)
                        .and_then(|m| m.get("readings"))
                        .and_then(Value::as_array)
                    {
                        for r in readings {
                            if tx_emitted >= MAX_TRANSCEIVER_METRICS {
                                break;
                            }
                            if let Some(val) = finite_f64(r.get("value")) {
                                let lane = r
                                    .get("lane")
                                    .and_then(|v| {
                                        v.as_i64()
                                            .map(|i| i.to_string())
                                            .or_else(|| v.as_str().map(ToString::to_string))
                                    })
                                    .unwrap_or_default();
                                push_pt(
                                    &mut points,
                                    metric_name,
                                    val,
                                    &[
                                        ("interfaceIndex", idx_str.clone()),
                                        ("interfaceName", if_name.clone()),
                                        ("lane", lane),
                                    ],
                                );
                                tx_emitted += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    points
}
