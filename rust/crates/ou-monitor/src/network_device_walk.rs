//! Full server-side Network Device SNMP/ICMP poll processing pipeline (`#14428` Finding 3,
//! matching Node's `NetworkDeviceWalkUtil.processWalkResult`):
//!
//! 1. Server-side interface, Fibre Channel, and OID counter rate computation (`snmp_rates`)
//! 2. SNMP table materialization & cell-capped snapshot merge (`snmp_tables`)
//! 3. Optical transceiver DOM snapshot merge & 30-day RX history (`snmp_transceivers`)
//! 4. CAS out-of-order `NetworkDevice` inventory, `systemInfo`, `entityInfo`, LLDP/CDP,
//!    and accurate `interfacesUp`/`interfacesDown` sync (skipping `monitoringMethod == 'Monitor'`),
//!    and what it learned of the device: what it sets up of it (`network_device_setup`), and its
//!    addresses (`network_device_addresses`)
//! 5. `NetworkInterface` upsert + unmonitored interface pruning before metrics & evaluation
//! 6. The discovered devices its tables show (`ou_domain_core::network_endpoints`) and the
//!    MACs its ARP table teaches (`ou_domain_core::network_mac_learning`)
//! 7. ClickHouse `MetricItemV3` write (`save_walk_metrics`)
//! 8. Monitor fan-out with top-level `isOnline`, `responseTimeInMs`, `isTimeout`.

use crate::criteria::stored_id;
use crate::evaluation_summary::OnCallPageTiming;
use crate::evaluator::{says_nothing, EvaluationError, PgMonitorEvaluator};
use crate::monitor_metrics::{names, serialize_metric_points_ndjson, MonitorMetricPoint};
use crate::network_device_addresses::{name_looked_up, PolledAddresses};
use crate::network_device_ping::{failure_cause_of_poll, ping_for_monitors};
use crate::network_device_setup::DeviceSetup;
use crate::probe_step_gate::{is_capability_declared, probe_capability};
use crate::snmp_rates::{
    attach_interface_rates, attach_oid_rates, build_rate_baseline_walk_log, FIBRE_CHANNEL_COUNTERS,
};
use crate::snmp_tables::{table_points, DeviceTables};
use crate::snmp_transceivers::merge_transceiver_snapshot;
use crate::snmp_trap_routing::find_steps_of_device;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::PgService;
use ou_domain_core::infra_jobs::inventory_items::copy_refreshed_device;
use ou_domain_core::network_endpoints::{read_walk, write_walk, Walk};
use ou_domain_core::network_mac_learning::{learn_from_bindings, Reader};
use ou_domain_core::network_manufacturer::refresh_manufacturer;
use ou_domain_core::network_parity::request_network_site_rollup;
use ou_domain_core::network_site_rollup::is_monitor_backed;
use ou_network_events::device_vendor::snmp_vendor_name;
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

fn list_of(stored: Option<Value>) -> Vec<Value> {
    match stored {
        Some(Value::Array(entries)) => entries,
        _ => Vec::new(),
    }
}

/// The ports of the optics that a poll read, sorted. The criteria judge the stored ones too, and
/// those would be charted again as if they were new.
fn ports_of_optics_read(snmp: &Value) -> Vec<i32> {
    let results = snmp.get("transceiverResults").and_then(Value::as_array);
    let results = results.into_iter().flatten();
    let mut ports: Vec<i32> = results.filter_map(iface_index).collect();
    ports.sort_unstable();
    ports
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

pub(crate) fn normalize_mac(raw: &str) -> Option<String> {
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

pub(crate) fn iface_index(iface: &Value) -> Option<i32> {
    iface
        .get("index")
        .or_else(|| iface.get("interfaceIndex"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str()?.trim().parse::<i64>().ok())
        })
        .and_then(|n| i32::try_from(n).ok())
}

/// The device that a report is about.
fn device_of(report: &Value) -> Option<Uuid> {
    let named = report.get("networkDeviceId");
    let named = stored_id(named.or_else(|| report.get("deviceId")))?;
    Uuid::parse_str(&named).ok()
}

/// Processes a probe's report of a poll of a network device, which came in at `received_at`.
///
/// It can wait for a worker behind many others, and be taken after a report that came in later.
/// So what the poll saw is timed by `received_at`, and nothing is put back over a later one
/// (#7194, #7389).
pub async fn process_network_device_poll(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    evaluator: &PgMonitorEvaluator,
    probe_id: Uuid,
    mut report: Value,
    received_at: DateTime<Utc>,
) -> Result<NetworkDevicePollResult, EvaluationError> {
    let now = Utc::now();
    let mut result = NetworkDevicePollResult::default();
    let Some(device_id) = device_of(&report) else {
        return Ok(result);
    };
    result.device_id = Some(device_id);

    let Some(dev_row) = sqlx::query(
        r#"SELECT "projectId", "name", "hostname", "siteId", "lastWalkLog",
                  "lastPollReceivedAt", "lastPolledAt", "refreshRequestedAt",
                  "monitoringMethod", "snmpTables",
                  "oidTemplateId", "snmpTableSnapshot", "transceiverSnapshot",
                  "lldpNeighbors", "cdpNeighbors", "discoveredDetails"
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
    let hostname: Option<String> = dev_row.try_get("hostname")?;
    let discovered_details: Option<Value> = dev_row.try_get("discoveredDetails")?;
    let site_id: Option<Uuid> = dev_row.try_get("siteId")?;
    let prev_walk_log: Option<Value> = dev_row.try_get("lastWalkLog")?;
    let last_poll_received: Option<DateTime<Utc>> = dev_row.try_get("lastPollReceivedAt")?;
    let last_polled: Option<DateTime<Utc>> = dev_row.try_get("lastPolledAt")?;
    let refresh_asked: Option<DateTime<Utc>> = dev_row.try_get("refreshRequestedAt")?;
    let monitoring_method: Option<String> = dev_row.try_get("monitoringMethod")?;
    let tables = DeviceTables {
        project_id,
        oid_template_id: dev_row.try_get("oidTemplateId")?,
        own: list_of(dev_row.try_get("snmpTables")?),
        stored: list_of(dev_row.try_get("snmpTableSnapshot")?),
    };
    let prev_transceiver_snapshot: Option<Value> = dev_row.try_get("transceiverSnapshot")?;
    let prev_lldp: Option<Value> = dev_row.try_get("lldpNeighbors")?;
    let prev_cdp: Option<Value> = dev_row.try_get("cdpNeighbors")?;

    let is_monitor_only = is_monitor_backed(monitoring_method.as_deref());
    let is_out_of_order = last_poll_received.is_some_and(|prev| prev > received_at);

    let poll_mode = report
        .get("pollMode")
        .and_then(Value::as_str)
        .unwrap_or("snmp")
        .to_ascii_lowercase();

    let looked_up = name_looked_up(&report);
    let device = (device_id, hostname.as_deref().unwrap_or_default());
    evaluator
        .read_poll_without_ping(probe_id, device, &mut report)
        .await;
    if says_nothing(&report) {
        result.skipped_monitor_only = is_monitor_only;
        result.skipped_out_of_order = is_out_of_order && !is_monitor_only;
        let ids = (project_id, device_id, probe_id);
        return note_poll_without_answer(pool, evaluator, ids, &report, received_at, result).await;
    }
    if let Some(ping) = report.get_mut("pingResponse").filter(|v| v.is_object()) {
        *ping = ping_for_monitors(ping);
    }

    // 1. Server-side rates, table materialization, and transceiver merge on snmpResponse.
    let mut merged_table_snapshot: Option<Value> = None;
    let mut merged_transceiver_snapshot: Option<Value> = None;
    let mut new_walk_log: Option<Value> = None;

    let probe_walks_tables = is_capability_declared(&report, probe_capability::SNMP_TABLES);
    if let Some(snmp_val) = report.get_mut("snmpResponse").filter(|v| v.is_object()) {
        let before = prev_walk_log.as_ref();
        attach_interface_rates(snmp_val, before, received_at);
        attach_oid_rates(snmp_val, before, received_at);
        new_walk_log = Some(build_rate_baseline_walk_log(snmp_val, before, received_at));

        match tables
            .take_in_walk(pool, snmp_val, probe_walks_tables, received_at)
            .await
        {
            Ok(kept) => merged_table_snapshot = kept,
            Err(err) => tracing::warn!(
                device_id = %device_id,
                error = %err,
                "could not read which SNMP tables a device has: they stay as the last poll left them"
            ),
        }

        merged_transceiver_snapshot =
            merge_transceiver_snapshot(snmp_val, prev_transceiver_snapshot.as_ref(), received_at);
    }

    // 2. Reachability & top-level `isOnline` / `responseTimeInMs` / `isTimeout`.
    let ping = report.get("pingResponse").filter(|v| v.is_object());
    let snmp = report.get("snmpResponse").filter(|v| v.is_object());
    let ping_online = ping.and_then(|p| p.get("isReachable").and_then(Value::as_bool));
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
                let count = |is_up: bool| {
                    let of_state = ifaces
                        .iter()
                        .filter(|iface| iface_admin_up(iface) && iface_oper_up(iface) == is_up);
                    i32::try_from(of_state.count()).unwrap_or(i32::MAX)
                };
                interfaces_total = Some(i32::try_from(ifaces.len()).unwrap_or(i32::MAX));
                interfaces_up = Some(count(true));
                interfaces_down = Some(count(false));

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
        sync_network_device_inventory(
            pool,
            &NetworkDeviceInventorySyncInput {
                service: evaluator.service(),
                project_id,
                device_id,
                device_name: &device_name,
                site_id,
                probe_id,
                received_at,
                processed_at: now,
                is_online,
                poll_mode: &poll_mode,
                snmp_online,
                snmp,
                iface_counts: (interfaces_total, interfaces_up, interfaces_down),
                prev_lldp: prev_lldp.as_ref(),
                prev_cdp: prev_cdp.as_ref(),
                new_walk_log: new_walk_log.as_ref(),
                merged_table_snapshot: merged_table_snapshot.as_ref(),
                merged_transceiver_snapshot: merged_transceiver_snapshot.as_ref(),
                answers_a_refresh: refresh_asked.is_some_and(|asked_at| {
                    last_polled.is_none_or(|polled_at| polled_at < asked_at)
                }),
            },
            &mut result,
        )
        .await?;
        PolledAddresses {
            project_id,
            device_id,
            hostname: hostname.as_deref().unwrap_or_default(),
            details: discovered_details.as_ref(),
            probe_id,
            received_at,
            looked_up: &looked_up,
            interfaces: snmp.and_then(|snmp| snmp.get("interfaces")),
        }
        .record(pool)
        .await;
    }

    // 6. Neither charted nor judged: the interfaces and the optics nobody monitors.
    for parts in ["/snmpResponse/interfaces", "/snmpResponse/transceivers"] {
        if let Some(parts) = report.pointer_mut(parts).and_then(Value::as_array_mut) {
            parts.retain(|part| {
                iface_index(part).is_none_or(|index| !unmonitored_indexes.contains(&index))
            });
        }
    }

    // 7. Write ClickHouse `MetricItemV3` rows.
    if let Some(clickhouse) = clickhouse {
        let points = build_walk_metric_points(&WalkMetricPointsInput {
            project_id,
            device_id,
            device_name: &device_name,
            probe_id,
            is_online,
            report: &report,
            time: received_at,
            retention_days: MonitorMetricRetention::shared()
                .retention_days(pool, now)
                .await,
        });
        result.metric_points_written =
            save_walk_metrics(clickhouse, evaluator, device_id, &points).await;
    }

    // Strip raw `transceiverResults` before monitor fan-out (keeping merged `transceivers`).
    if let Some(snmp_obj) = report
        .get_mut("snmpResponse")
        .and_then(Value::as_object_mut)
    {
        snmp_obj.remove("transceiverResults");
    }

    // The monitors were judged by a later poll already.
    if result.skipped_out_of_order {
        return Ok(result);
    }

    // 8. Monitor fan-out with top-level `isOnline`, `responseTimeInMs` (SNMP only), `isTimeout`.
    fan_out_network_device_monitors(
        pool,
        evaluator,
        &NetworkDeviceFanOutInput {
            project_id,
            device_id,
            probe_id,
            is_online: Some(is_online),
            snmp_response_time_ms,
            snmp_is_timeout,
            report: &report,
            received_at,
            now,
        },
        &mut result,
    )
    .await?;

    Ok(result)
}

/// Notes a poll that says nothing of its device: the probe cannot ping it, and heard nothing of it
/// otherwise (#17751). The device and its monitors keep what the last one that did said of them.
/// That the poll came is noted, as a device whose polls stop is taken for one that is offline.
async fn note_poll_without_answer(
    pool: &PgPool,
    evaluator: &PgMonitorEvaluator,
    (project_id, device_id, probe_id): (Uuid, Uuid, Uuid),
    report: &Value,
    received_at: DateTime<Utc>,
    mut result: NetworkDevicePollResult,
) -> Result<NetworkDevicePollResult, EvaluationError> {
    if result.skipped_out_of_order {
        return Ok(result);
    }
    if !result.skipped_monitor_only {
        sqlx::query(
            r#"UPDATE "NetworkDevice" SET "lastPollReceivedAt" = $3
               WHERE "_id" = $1 AND "probeId" = $2 AND "deletedAt" IS NULL
                 AND ("lastPollReceivedAt" IS NULL OR "lastPollReceivedAt" <= $3)"#,
        )
        .bind(device_id)
        .bind(probe_id)
        .bind(received_at)
        .execute(pool)
        .await?;
    }
    let poll = NetworkDeviceFanOutInput {
        project_id,
        device_id,
        probe_id,
        is_online: None,
        snmp_response_time_ms: None,
        snmp_is_timeout: None,
        report,
        received_at,
        now: Utc::now(),
    };
    fan_out_network_device_monitors(pool, evaluator, &poll, &mut result).await?;
    Ok(result)
}

/// Writes the points of a poll, and enters them in the list of metrics. Returns how many it wrote.
async fn save_walk_metrics(
    clickhouse: &ClickHouseClient,
    evaluator: &PgMonitorEvaluator,
    device_id: Uuid,
    points: &[MonitorMetricPoint],
) -> usize {
    if points.is_empty() {
        return 0;
    }
    let ndjson = serialize_metric_points_ndjson(points);
    // Behind the walk: the monitors of the device are judged after it (#17211).
    if let Err(err) = clickhouse
        .insert_behind("MetricItemV3", ndjson.into_bytes())
        .await
    {
        tracing::warn!(
            device_id = %device_id,
            point_count = points.len(),
            error = %err,
            "failed to write network device walk metrics to ClickHouse"
        );
        return 0;
    }
    evaluator.metric_list().enter(points).await;
    points.len()
}

struct NetworkDeviceInventorySyncInput<'a> {
    service: &'a PgService,
    project_id: Uuid,
    device_id: Uuid,
    device_name: &'a str,
    site_id: Option<Uuid>,
    probe_id: Uuid,
    received_at: DateTime<Utc>,
    /// When a worker took the poll in. A backlog does not stop a device's polls, so this and not
    /// `received_at` says whether they still come (`lastPolledAt`).
    processed_at: DateTime<Utc>,
    is_online: bool,
    poll_mode: &'a str,
    snmp_online: Option<bool>,
    snmp: Option<&'a Value>,
    iface_counts: (Option<i32>, Option<i32>, Option<i32>),
    prev_lldp: Option<&'a Value>,
    prev_cdp: Option<&'a Value>,
    new_walk_log: Option<&'a Value>,
    merged_table_snapshot: Option<&'a Value>,
    merged_transceiver_snapshot: Option<&'a Value>,
    /// The first poll since somebody asked to read the device again (`isFirstPollSinceRefresh`).
    answers_a_refresh: bool,
}

async fn sync_network_device_inventory(
    pool: &PgPool,
    input: &NetworkDeviceInventorySyncInput<'_>,
    result: &mut NetworkDevicePollResult,
) -> Result<(), EvaluationError> {
    let NetworkDeviceInventorySyncInput {
        service,
        project_id,
        device_id,
        device_name,
        site_id,
        probe_id,
        received_at,
        processed_at,
        is_online,
        poll_mode,
        snmp_online,
        snmp,
        iface_counts,
        prev_lldp,
        prev_cdp,
        new_walk_log,
        merged_table_snapshot,
        merged_transceiver_snapshot,
        answers_a_refresh,
    } = *input;
    let (interfaces_total, interfaces_up, interfaces_down) = iface_counts;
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
        .map(|secs| {
            ou_tz::earlier(
                received_at,
                ChronoDuration::try_seconds(secs.round() as i64),
            )
        });

    let vendor = truncate_str(
        ent_info
            .and_then(|e| e.get("manufacturer").or_else(|| e.get("vendor")))
            .and_then(Value::as_str),
        100,
    )
    .or_else(|| {
        // Many a device keeps no hardware table: what it answers it is names its maker too.
        snmp_vendor_name(sys_object_id.as_deref(), sys_descr.as_deref()).map(str::to_string)
    });
    let device_model = truncate_str(
        ent_info
            .and_then(|e| e.get("model"))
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

    // Its site, whether this is another verdict than the one before, or its first, its name, and
    // whether it takes its maker's OIDs and tables.
    type Written = (Option<Uuid>, bool, Option<String>, bool, bool);
    let written: Option<Written> = sqlx::query_as(
        r#"WITH "before" AS (
             SELECT "_id", "isReachable" FROM "NetworkDevice" WHERE "_id" = $1
           ), "written" AS (
           UPDATE "NetworkDevice"
           SET "lastPolledAt" = $28,
               "lastPollReceivedAt" = $3,
               "isReachable" = $4,
               "isSnmpReachable" = CASE WHEN $5::boolean THEN NULL ELSE COALESCE($6, "isSnmpReachable") END,
               "lastSeenAt" = GREATEST("lastSeenAt", $7),
               "lastSnmpSeenAt" = GREATEST("lastSnmpSeenAt", $8),
               "interfacesTotal" = CASE WHEN $5::boolean THEN NULL ELSE COALESCE($9, "interfacesTotal") END,
               "interfacesUp" = CASE WHEN $5::boolean THEN NULL ELSE COALESCE($10, "interfacesUp") END,
               "interfacesDown" = CASE WHEN $5::boolean THEN NULL ELSE COALESCE($11, "interfacesDown") END,
               "sysDescr" = COALESCE($12, "sysDescr"),
               "sysObjectId" = COALESCE($13, "sysObjectId"),
               "sysLocation" = COALESCE($14, "sysLocation"),
               "sysContact" = COALESCE($15, "sysContact"),
               "snmpEngineId" = COALESCE($16, "snmpEngineId"),
               "lastRebootedAt" = COALESCE($17, "lastRebootedAt"),
               "vendor" = COALESCE($18, "vendor"),
               "deviceModel" = COALESCE($19, "deviceModel"),
               "serialNumber" = COALESCE($20, "serialNumber"),
               "firmwareVersion" = COALESCE($21, "firmwareVersion"),
               "softwareVersion" = COALESCE($22, "softwareVersion"),
               "lldpNeighbors" = CASE WHEN $23::jsonb IS NOT NULL THEN $23 ELSE "lldpNeighbors" END,
               "cdpNeighbors" = CASE WHEN $24::jsonb IS NOT NULL THEN $24 ELSE "cdpNeighbors" END,
               "lastWalkLog" = COALESCE($25, "lastWalkLog"),
               "snmpTableSnapshot" = COALESCE($26, "snmpTableSnapshot"),
               "transceiverSnapshot" = COALESCE($27, "transceiverSnapshot"),
               "updatedAt" = CURRENT_TIMESTAMP
           WHERE "_id" = $1
             AND "probeId" = $2
             AND "deletedAt" IS NULL
             AND ("lastPollReceivedAt" IS NULL OR "lastPollReceivedAt" <= $3)
             AND lower(btrim(COALESCE("monitoringMethod", ''))) <> 'monitor'
           RETURNING "_id", "siteId", "isReachable", "sysName",
             "autoApplyVendorHealthTemplate" AND "oidTemplateId" IS NULL AS "takes",
             COALESCE("snmpOids", '[]') IN ('[]', 'null') AS "hasNoOids",
             COALESCE("snmpTables", '[]') IN ('[]', 'null') AS "hasNoTables")
           SELECT w."siteId", w."isReachable" IS DISTINCT FROM b."isReachable", w."sysName",
             w."takes" AND w."hasNoOids", w."takes" AND w."hasNoTables"
           FROM "written" w JOIN "before" b ON b."_id" = w."_id""#,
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
    .bind(&sys_descr)
    .bind(&sys_object_id)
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
    .bind(new_walk_log)
    .bind(merged_table_snapshot)
    .bind(merged_transceiver_snapshot)
    .bind(processed_at)
    .fetch_optional(pool)
    .await?;

    if let Some((at_site, is_another_verdict, held_name, takes_oids, takes_tables)) = written {
        result.inventory_updated = true;
        if let (Some(at_site), true) = (at_site, is_another_verdict) {
            request_network_site_rollup(pool, project_id, at_site).await;
        }
        let setup = DeviceSetup {
            device_id,
            held_name: held_name.as_deref(),
            takes_oids,
            takes_tables,
            sys_name: sys_name.as_deref(),
            sys_object_id: sys_object_id.as_deref(),
            sys_descr: sys_descr.as_deref(),
        };
        setup.write(service).await;
        if last_snmp_seen_at.is_some() {
            if let Err(err) = refresh_manufacturer(pool, &[device_id]).await {
                tracing::error!(
                    "The maker of network device {device_id} was not worked out again after its poll: {err}"
                );
            }
        }

        if answers_a_refresh {
            copy_refreshed_device(pool, device_id).await;
        }

        // 5. What is plugged into the device, and the MACs its ARP table teaches.
        let walked_endpoints = snmp.filter(|snmp| {
            snmp.get("fdbEntries").is_some_and(Value::is_array)
                || snmp.get("arpEntries").is_some_and(Value::is_array)
        });
        if let Some(snmp_ref) = walked_endpoints {
            let seen = read_walk(Walk {
                snmp: snmp_ref,
                lldp: lldp_neighbors.as_ref().or(prev_lldp),
                cdp: cdp_neighbors.as_ref().or(prev_cdp),
            });
            match write_walk(pool, project_id, device_id, site_id, &seen, received_at).await {
                Ok(counts) => result.endpoints_upserted = counts.written,
                Err(err) => tracing::error!(
                    "Failed to update the discovered devices from the walk of network device {device_id}: {err}"
                ),
            }
            let bindings: Vec<(String, String)> = seen
                .addresses
                .iter()
                .map(|(mac, seen)| (mac.clone(), seen.address.clone()))
                .collect();
            let reader = Reader::NetworkDevice {
                id: device_id,
                name: device_name.to_string(),
            };
            if let Err(err) =
                learn_from_bindings(pool, project_id, site_id, &bindings, &reader, received_at)
                    .await
            {
                tracing::error!(
                    "Failed to learn device MAC addresses from the ARP table of network device {device_id}: {err}"
                );
            }
        }
    } else {
        result.skipped_out_of_order = true;
    }
    Ok(())
}

struct NetworkDeviceFanOutInput<'a> {
    project_id: Uuid,
    device_id: Uuid,
    probe_id: Uuid,
    /// None when the poll says nothing of the device.
    is_online: Option<bool>,
    snmp_response_time_ms: Option<f64>,
    snmp_is_timeout: Option<bool>,
    report: &'a Value,
    received_at: DateTime<Utc>,
    now: DateTime<Utc>,
}

/// Judges the poll once for each step that watches the device, by that step's criteria.
async fn fan_out_network_device_monitors(
    pool: &PgPool,
    evaluator: &PgMonitorEvaluator,
    input: &NetworkDeviceFanOutInput<'_>,
    result: &mut NetworkDevicePollResult,
) -> Result<(), EvaluationError> {
    let NetworkDeviceFanOutInput {
        project_id,
        device_id,
        probe_id,
        is_online,
        snmp_response_time_ms,
        snmp_is_timeout,
        report,
        received_at,
        now,
    } = *input;
    let came_in_at = json!(received_at.to_rfc3339());
    for (monitor_id, step_id) in find_steps_of_device(pool, project_id, device_id).await? {
        let mut eval_payload = json!({
            "monitorId": monitor_id.to_string(),
            "projectId": project_id.to_string(),
            "probeId": probe_id.to_string(),
            "networkDeviceId": device_id.to_string(),
            "monitoredAt": came_in_at,
        });
        OnCallPageTiming::stamp_monitor_data_received_at(&mut eval_payload, Some(&came_in_at), now);
        if let Some(obj) = eval_payload.as_object_mut() {
            if let Some(step_id) = step_id {
                obj.insert("monitorStepId".to_string(), json!(step_id));
            }
            if let Some(is_online) = is_online {
                obj.insert("isOnline".to_string(), json!(is_online));
            }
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
            if let Some(fallback) = report.get("pingFallback") {
                obj.insert("pingFallback".to_string(), fallback.clone());
            }
            let cause = failure_cause_of_poll(report, is_online == Some(true));
            obj.insert("failureCause".to_string(), json!(cause));
        }
        match evaluator.evaluate_network_device(&eval_payload, now).await {
            Ok(_) => result.monitors_evaluated += 1,
            Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
            Err(err) => {
                evaluator
                    .give_up_check(Some(monitor_id), &err.to_string())
                    .await;
            }
        }
    }
    Ok(())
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
                   WHERE "_id" = $1 AND ("lastSeenAt" IS NULL OR "lastSeenAt" <= $15)"#,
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

/// Inputs for [`build_walk_metric_points`].
#[derive(Debug)]
pub struct WalkMetricPointsInput<'a> {
    pub project_id: Uuid,
    pub device_id: Uuid,
    pub device_name: &'a str,
    pub probe_id: Uuid,
    pub is_online: bool,
    pub report: &'a Value,
    pub time: DateTime<Utc>,
    pub retention_days: i64,
}

/// Builds ClickHouse `MetricItemV3` points (`primaryEntityType = "NetworkDevice"`) for one
/// processed network-device poll (`save_walk_metrics`).
pub fn build_walk_metric_points(input: &WalkMetricPointsInput<'_>) -> Vec<MonitorMetricPoint> {
    let WalkMetricPointsInput {
        project_id,
        device_id,
        device_name,
        probe_id,
        is_online,
        report,
        time,
        retention_days,
    } = *input;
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
        let tables = snmp.get("tables").and_then(Value::as_array);
        let tables = tables.map(Vec::as_slice).unwrap_or_default();
        for (value, attributes) in table_points(tables).take(MAX_TABLE_METRICS) {
            push_pt(&mut points, names::SNMP_TABLE_VALUE, value, &attributes);
        }

        // Transceiver DOM readings (cap 2048).
        let read_now = ports_of_optics_read(snmp);
        let mut tx_emitted = 0usize;
        if let Some(txs) = snmp.get("transceivers").and_then(Value::as_array) {
            for tx in txs {
                if tx.get("isPresent") != Some(&Value::Bool(true))
                    || iface_index(tx).is_none_or(|index| read_now.binary_search(&index).is_err())
                {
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
