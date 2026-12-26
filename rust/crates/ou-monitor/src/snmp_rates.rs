//! Server-side SNMP interface, Fibre Channel, and OID counter rate calculation
//! (`#14428` Finding 3, matching Node's `NetworkDeviceInterfaceRates.ts` and
//! `NetworkDeviceOidRates.ts`).

use crate::criteria::date_at;
use crate::criteria_types::normalize_snmp_oid;
use chrono::{DateTime, Utc};
use ou_network_events::device_text::is_same_name;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// All 9 Fibre Channel counters tracked per interface.
pub const FIBRE_CHANNEL_COUNTERS: [&str; 9] = [
    "crcErrors",
    "invalidTransmissionWords",
    "linkFailures",
    "lossOfSync",
    "lossOfSignal",
    "discards",
    "timeoutDiscards",
    "creditLoss",
    "bbCreditZero",
];

/// Subset of Fibre Channel counters that sum into interface `errorsPerSecond`.
pub const FIBRE_CHANNEL_ERROR_COUNTERS: [&str; 7] = [
    "crcErrors",
    "invalidTransmissionWords",
    "linkFailures",
    "lossOfSync",
    "lossOfSignal",
    "discards",
    "timeoutDiscards",
];

fn round_dp(val: f64, places: i32) -> f64 {
    let factor = 10f64.powi(places);
    (val * factor).round() / factor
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

fn interface_index_of(iface: &Value) -> Option<i64> {
    iface
        .get("index")
        .or_else(|| iface.get("interfaceIndex"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str()?.trim().parse::<i64>().ok())
        })
}

/// Computes `inBitsPerSecond`, `outBitsPerSecond`, `utilizationPercent`, `errorsPerSecond`,
/// and Fibre Channel `ratesPerSecond` on `snmp_response.interfaces` from the delta against
/// `previous_walk_log` (`NetworkDeviceInterfaceRates.attachInterfaceRates`).
pub fn attach_interface_rates(
    snmp_response: &mut Value,
    previous_walk_log: Option<&Value>,
    received_at: DateTime<Utc>,
) {
    let Some(prev_log) = previous_walk_log else {
        return;
    };
    let Some(prev_at) = date_at(prev_log.get("monitoredAt")) else {
        return;
    };
    let elapsed_secs = (received_at - prev_at).num_milliseconds() as f64 / 1000.0;
    if !elapsed_secs.is_finite() || elapsed_secs <= 0.0 {
        return;
    }

    let mut prev_by_idx: HashMap<i64, &Value> = HashMap::new();
    if let Some(prev_ifaces) = prev_log
        .pointer("/snmpResponse/interfaces")
        .and_then(Value::as_array)
    {
        for pi in prev_ifaces {
            if let Some(idx) = interface_index_of(pi) {
                prev_by_idx.insert(idx, pi);
            }
        }
    }
    if prev_by_idx.is_empty() {
        return;
    }

    let Some(ifaces) = snmp_response
        .get_mut("interfaces")
        .and_then(Value::as_array_mut)
    else {
        return;
    };

    for iface in ifaces.iter_mut() {
        let Some(idx) = interface_index_of(iface) else {
            continue;
        };
        let Some(prev) = prev_by_idx.get(&idx).copied() else {
            continue;
        };
        // A device that numbered its ports anew counts another port under this number now.
        let names = [iface.get("name"), prev.get("name")].map(|name| name.and_then(Value::as_str));
        if let [Some(name), Some(prev_name)] = names {
            if !is_same_name(name, prev_name) {
                continue;
            }
        }
        let Some(obj) = iface.as_object_mut() else {
            continue;
        };

        let in_bps = match (
            finite_f64(obj.get("inOctets")),
            finite_f64(prev.get("inOctets")),
        ) {
            (Some(curr), Some(old)) if curr >= old => {
                let bps = round_dp((curr - old) * 8.0 / elapsed_secs, 2);
                obj.insert("inBitsPerSecond".to_string(), json!(bps));
                Some(bps)
            }
            _ => None,
        };
        let out_bps = match (
            finite_f64(obj.get("outOctets")),
            finite_f64(prev.get("outOctets")),
        ) {
            (Some(curr), Some(old)) if curr >= old => {
                let bps = round_dp((curr - old) * 8.0 / elapsed_secs, 2);
                obj.insert("outBitsPerSecond".to_string(), json!(bps));
                Some(bps)
            }
            _ => None,
        };

        let speed_bps = finite_f64(obj.get("speedInBitsPerSecond"))
            .or_else(|| finite_f64(obj.get("speed")).filter(|&s| s > 0.0));
        if let Some(speed) = speed_bps.filter(|&s| s > 0.0) {
            let max_bps = match (in_bps, out_bps) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if let Some(peak) = max_bps {
                let util = round_dp((peak / speed) * 100.0, 2);
                obj.insert("utilizationPercent".to_string(), json!(util));
            }
        }

        // Fibre Channel counter rates
        let mut fc_err_sum = 0.0;
        let mut fc_err_any = false;
        if let (Some(curr_fc), Some(prev_fc)) = (
            obj.get_mut("fibreChannel").and_then(Value::as_object_mut),
            prev.get("fibreChannel").and_then(Value::as_object),
        ) {
            let mut rates = Map::new();
            for counter in FIBRE_CHANNEL_COUNTERS {
                let curr_v = curr_fc
                    .get("counters")
                    .and_then(|c| finite_f64(c.get(counter)))
                    .or_else(|| finite_f64(curr_fc.get(counter)));
                let prev_v = prev_fc
                    .get("counters")
                    .and_then(|c| finite_f64(c.get(counter)))
                    .or_else(|| finite_f64(prev_fc.get(counter)));
                if let (Some(c), Some(p)) = (curr_v, prev_v) {
                    if c >= p {
                        let rate = round_dp((c - p) / elapsed_secs, 4);
                        rates.insert(counter.to_string(), json!(rate));
                        if FIBRE_CHANNEL_ERROR_COUNTERS.contains(&counter) {
                            fc_err_sum += rate;
                            fc_err_any = true;
                        }
                    }
                }
            }
            if !rates.is_empty() {
                curr_fc.insert("ratesPerSecond".to_string(), Value::Object(rates));
            }
        }

        if fc_err_any {
            obj.insert(
                "errorsPerSecond".to_string(),
                json!(round_dp(fc_err_sum, 4)),
            );
        } else {
            let in_err_d = match (
                finite_f64(obj.get("inErrors")),
                finite_f64(prev.get("inErrors")),
            ) {
                (Some(c), Some(p)) if c >= p => Some(c - p),
                _ => None,
            };
            let out_err_d = match (
                finite_f64(obj.get("outErrors")),
                finite_f64(prev.get("outErrors")),
            ) {
                (Some(c), Some(p)) if c >= p => Some(c - p),
                _ => None,
            };
            if in_err_d.is_some() || out_err_d.is_some() {
                let total_d = in_err_d.unwrap_or(0.0) + out_err_d.unwrap_or(0.0);
                obj.insert(
                    "errorsPerSecond".to_string(),
                    json!(round_dp(total_d / elapsed_secs, 4)),
                );
            }
        }
    }
}

fn is_counter_oid_type(ty: Option<&str>) -> bool {
    matches!(
        ty.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("counter" | "counter32" | "counter64")
    )
}

/// Strips any incoming `ratePerSecond` from `snmp_response.oidResponses` and computes
/// server-side `ratePerSecond` for `Counter` / `Counter32` / `Counter64` OIDs against
/// `previous_walk_log.oidCounters`.
pub fn attach_oid_rates(
    snmp_response: &mut Value,
    previous_walk_log: Option<&Value>,
    received_at: DateTime<Utc>,
) {
    let Some(oid_responses) = snmp_response
        .get_mut("oidResponses")
        .and_then(Value::as_array_mut)
    else {
        return;
    };

    // Always strip untrusted incoming ratePerSecond values first.
    for resp in oid_responses.iter_mut() {
        if let Some(obj) = resp.as_object_mut() {
            obj.remove("ratePerSecond");
        }
    }

    let Some(prev_counters) = previous_walk_log
        .and_then(|l| l.get("oidCounters"))
        .and_then(Value::as_object)
    else {
        return;
    };
    let Some(prev_at) = date_at(prev_counters.get("readAt")) else {
        return;
    };
    let elapsed_secs = (received_at - prev_at).num_milliseconds() as f64 / 1000.0;
    if !elapsed_secs.is_finite() || elapsed_secs <= 0.0 {
        return;
    }
    let Some(prev_vals) = prev_counters.get("values").and_then(Value::as_object) else {
        return;
    };

    for resp in oid_responses.iter_mut() {
        let Some(obj) = resp.as_object_mut() else {
            continue;
        };
        if !is_counter_oid_type(obj.get("type").and_then(Value::as_str)) {
            continue;
        }
        let Some(oid) = obj.get("oid").and_then(Value::as_str) else {
            continue;
        };
        let norm_oid = normalize_snmp_oid(oid);
        let Some(curr) = finite_f64(obj.get("value")) else {
            continue;
        };
        let prev = finite_f64(prev_vals.get(&norm_oid)).or_else(|| finite_f64(prev_vals.get(oid)));
        if let Some(p) = prev {
            if curr >= p {
                let rate = round_dp((curr - p) / elapsed_secs, 2);
                obj.insert("ratePerSecond".to_string(), json!(rate));
            }
        }
    }
}

/// Says in a `lastWalkLog` that the last list of ports was empty. The ports before are kept, for
/// their counters.
const LISTED_NO_PORT: &str = "listedNoPort";

/// The ports in the last list that a device gave of them.
pub(crate) fn ports_listed_last(walk_log: &Value) -> Option<&Value> {
    if walk_log.get(LISTED_NO_PORT).is_some() {
        return None;
    }
    walk_log.pointer("/snmpResponse/interfaces")
}

/// Builds the compact `lastWalkLog` baseline stored on `NetworkDevice`, containing ONLY
/// stripped interface counter baselines and `oidCounters.{values, readAt}` (NEVER raw walk
/// payloads), and refusing to regress over a newer stored timestamp.
pub fn build_rate_baseline_walk_log(
    snmp_response: &Value,
    previous_walk_log: Option<&Value>,
    received_at: DateTime<Utc>,
) -> Value {
    let mut out = previous_walk_log
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    // Update interface baseline only if `received_at` is newer than previous `monitoredAt`.
    let prev_monitored = previous_walk_log.and_then(|l| date_at(l.get("monitoredAt")));
    let should_update_ifaces = prev_monitored.is_none_or(|prev| received_at > prev);
    if should_update_ifaces {
        if let Some(ifaces) = snmp_response.get("interfaces").and_then(Value::as_array) {
            if ifaces.is_empty() {
                out.insert(LISTED_NO_PORT.to_string(), json!(true));
            } else {
                out.remove(LISTED_NO_PORT);
                let stripped: Vec<Value> = ifaces
                    .iter()
                    .filter_map(|iface| {
                        let idx = interface_index_of(iface)?;
                        let mut m = Map::new();
                        m.insert("index".to_string(), json!(idx));
                        if let Some(name) = iface.get("name").and_then(Value::as_str) {
                            m.insert("name".to_string(), json!(name));
                        }
                        for k in ["inOctets", "outOctets", "inErrors", "outErrors"] {
                            if let Some(v) = finite_f64(iface.get(k)) {
                                m.insert(k.to_string(), json!(v));
                            }
                        }
                        if let Some(fc) = iface.get("fibreChannel").and_then(Value::as_object) {
                            let mut fc_c = Map::new();
                            for c in FIBRE_CHANNEL_COUNTERS {
                                let v = fc
                                    .get("counters")
                                    .and_then(|cc| finite_f64(cc.get(c)))
                                    .or_else(|| finite_f64(fc.get(c)));
                                if let Some(val) = v {
                                    fc_c.insert(c.to_string(), json!(val));
                                }
                            }
                            if !fc_c.is_empty() {
                                m.insert("fibreChannel".to_string(), json!({ "counters": fc_c }));
                            }
                        }
                        Some(Value::Object(m))
                    })
                    .collect();
                out.insert(
                    "snmpResponse".to_string(),
                    json!({ "interfaces": stripped }),
                );
                out.insert("monitoredAt".to_string(), json!(received_at.to_rfc3339()));
            }
        }
    }

    // Update OID counter baseline only if `received_at` is newer than previous `oidCounters.readAt`.
    let prev_oid_read = previous_walk_log.and_then(|l| date_at(l.pointer("/oidCounters/readAt")));
    let should_update_oids = prev_oid_read.is_none_or(|prev| received_at > prev);
    if should_update_oids {
        if let Some(oids) = snmp_response.get("oidResponses").and_then(Value::as_array) {
            let mut vals = Map::new();
            for resp in oids {
                if !is_counter_oid_type(resp.get("type").and_then(Value::as_str)) {
                    continue;
                }
                if let (Some(oid), Some(v)) = (
                    resp.get("oid").and_then(Value::as_str),
                    finite_f64(resp.get("value")),
                ) {
                    let norm = normalize_snmp_oid(oid);
                    if !norm.is_empty() {
                        vals.insert(norm, json!(v));
                    }
                }
            }
            if !vals.is_empty() {
                out.insert(
                    "oidCounters".to_string(),
                    json!({
                        "values": vals,
                        "readAt": received_at.to_rfc3339(),
                    }),
                );
            }
        }
    }

    Value::Object(out)
}
