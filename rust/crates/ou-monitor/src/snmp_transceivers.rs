//! Optical transceiver DOM snapshot merging, 30-day RX power history, missing-poll
//! confirmation (`missingPolls >= 3`), and health classification (`#14428` Finding 3,
//! matching Node's `NetworkDeviceTransceiverSnapshot.ts`).

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Consecutive missed polls on an admin-up port before confirming an optic is NotDetected.
pub const TRANSCEIVER_MISSING_CONFIRMATION_POLLS: u64 = 3;
/// Daily RX power history retention window in days.
pub const RX_POWER_HISTORY_DAYS: i64 = 30;

fn round_dp(v: f64, dp: i32) -> f64 {
    let f = 10f64.powi(dp);
    (v * f).round() / f
}

fn finite_f64(v: Option<&Value>) -> Option<f64> {
    v.and_then(|x| {
        x.as_f64()
            .or_else(|| x.as_i64().map(|i| i as f64))
            .or_else(|| x.as_str()?.trim().parse::<f64>().ok())
    })
    .filter(|n| n.is_finite())
}

fn iface_idx(v: &Value) -> Option<i64> {
    v.get("interfaceIndex")
        .or_else(|| v.get("index"))
        .and_then(|x| {
            x.as_i64()
                .or_else(|| x.as_str()?.trim().parse::<i64>().ok())
        })
}

/// Classifies health of a present transceiver from its DOM measurements & thresholds,
/// honoring port admin status (`PortDisabled` when admin-down).
pub fn classify_transceiver_health(
    optic: &Map<String, Value>,
    admin_up: Option<bool>,
) -> &'static str {
    if admin_up == Some(false) {
        return "PortDisabled";
    }
    let Some(meas) = optic.get("measurements").and_then(Value::as_object) else {
        return "NotJudged";
    };
    let mut judged_any = false;
    let mut saw_warning = false;

    for kind in [
        "rxPower",
        "txPower",
        "temperature",
        "voltage",
        "biasCurrent",
    ] {
        let Some(m) = meas.get(kind).and_then(Value::as_object) else {
            continue;
        };
        let high_alarm = finite_f64(m.get("highAlarm"));
        let low_alarm = finite_f64(m.get("lowAlarm"));
        let high_warn = finite_f64(m.get("highWarning"));
        let low_warn = finite_f64(m.get("lowWarning"));
        let has_thresholds = high_alarm.is_some()
            || low_alarm.is_some()
            || high_warn.is_some()
            || low_warn.is_some();
        if !has_thresholds {
            continue;
        }
        let Some(readings) = m.get("readings").and_then(Value::as_array) else {
            continue;
        };
        for r in readings {
            let Some(val) = finite_f64(r.get("value")) else {
                continue;
            };
            judged_any = true;
            if high_alarm.is_some_and(|h| val >= h) || low_alarm.is_some_and(|l| val <= l) {
                return "Alarm";
            }
            if high_warn.is_some_and(|h| val >= h) || low_warn.is_some_and(|l| val <= l) {
                saw_warning = true;
            }
        }
    }

    if !judged_any {
        "NotJudged"
    } else if saw_warning {
        "Warning"
    } else {
        "Healthy"
    }
}

fn current_rx_power_dbm(optic: &Map<String, Value>) -> Option<f64> {
    let readings = optic
        .get("measurements")
        .and_then(|v| v.get("rxPower"))
        .and_then(|v| v.get("readings"))
        .and_then(Value::as_array)?;
    let vals: Vec<f64> = readings
        .iter()
        .filter_map(|r| finite_f64(r.get("value")))
        .collect();
    if vals.is_empty() {
        return None;
    }
    vals.into_iter().reduce(f64::min)
}

fn update_rx_power_history(
    prev_history: Option<&Value>,
    rx_dbm: Option<f64>,
    now: DateTime<Utc>,
) -> Vec<Value> {
    let cutoff = now.date_naive() - ChronoDuration::days(RX_POWER_HISTORY_DAYS);
    let today = now.date_naive().format("%Y-%m-%d").to_string();

    let mut days: Vec<(String, f64, u64)> = Vec::new();
    if let Some(arr) = prev_history.and_then(Value::as_array) {
        for item in arr {
            let Some(day) = item.get("date").and_then(Value::as_str) else {
                continue;
            };
            let Ok(parsed) = NaiveDate::parse_from_str(day, "%Y-%m-%d") else {
                continue;
            };
            if parsed < cutoff {
                continue;
            }
            let Some(avg) = finite_f64(item.get("avgDbm")) else {
                continue;
            };
            let samples = item
                .get("sampleCount")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .max(1);
            days.push((day.to_string(), avg, samples));
        }
    }

    if let Some(val) = rx_dbm {
        if let Some((_, avg, cnt)) = days.iter_mut().find(|(d, _, _)| *d == today) {
            let new_cnt = *cnt + 1;
            *avg = round_dp((*avg * (*cnt as f64) + val) / (new_cnt as f64), 3);
            *cnt = new_cnt;
        } else {
            days.push((today, round_dp(val, 3), 1));
        }
    }

    days.sort_by(|a, b| a.0.cmp(&b.0));
    days.into_iter()
        .map(|(date, avg, cnt)| {
            json!({
                "date": date,
                "avgDbm": avg,
                "sampleCount": cnt,
            })
        })
        .collect()
}

/// Merges raw `snmpResponse.transceiverResults` (falling back to `transceivers` during
/// rollout) with `previous_snapshot` stored on `NetworkDevice.transceiverSnapshot`, attaches
/// the merged array to `snmpResponse.transceivers`, and returns the JSON value to persist.
pub fn merge_transceiver_snapshot(
    snmp_response: &mut Value,
    previous_snapshot: Option<&Value>,
    received_at: DateTime<Utc>,
) -> Value {
    let raw_polled: Vec<Value> = snmp_response
        .get("transceiverResults")
        .or_else(|| snmp_response.get("transceivers"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    // Build interface lookup for name, alias, and admin status.
    type IfaceMeta = (Option<String>, Option<String>, Option<bool>);
    let mut iface_meta: HashMap<i64, IfaceMeta> = HashMap::new();
    if let Some(ifaces) = snmp_response.get("interfaces").and_then(Value::as_array) {
        for iface in ifaces {
            if let Some(idx) = iface_idx(iface) {
                let name = iface
                    .get("name")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let alias = iface
                    .get("alias")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let admin_up = iface
                    .get("isAdministrativelyUp")
                    .and_then(Value::as_bool)
                    .or_else(|| {
                        iface
                            .get("adminStatus")
                            .and_then(Value::as_str)
                            .map(|s| s.eq_ignore_ascii_case("up"))
                    });
                iface_meta.insert(idx, (name, alias, admin_up));
            }
        }
    }

    let mut prev_by_idx: HashMap<i64, Value> = HashMap::new();
    let prev_arr = previous_snapshot.and_then(|v| {
        v.as_array()
            .or_else(|| v.get("transceivers").and_then(Value::as_array))
    });
    if let Some(arr) = prev_arr {
        for item in arr {
            if let Some(idx) = iface_idx(item) {
                prev_by_idx.insert(idx, item.clone());
            }
        }
    }

    let walk_failed = snmp_response
        .get("transceiverWalkFailure")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());

    let mut merged_by_idx: HashMap<i64, Value> = HashMap::new();

    for item in raw_polled {
        let Some(idx) = iface_idx(&item) else {
            continue;
        };
        let mut obj = item.as_object().cloned().unwrap_or_default();
        let prev = prev_by_idx.remove(&idx);
        let (iface_name, iface_alias, admin_up) =
            iface_meta.get(&idx).cloned().unwrap_or((None, None, None));

        if obj.get("interfaceName").is_none() {
            if let Some(n) = iface_name {
                obj.insert("interfaceName".to_string(), Value::String(n));
            }
        }
        if obj.get("interfaceAlias").is_none() {
            if let Some(a) = iface_alias {
                obj.insert("interfaceAlias".to_string(), Value::String(a));
            }
        }
        obj.insert("interfaceIndex".to_string(), json!(idx));
        obj.insert("isPresent".to_string(), Value::Bool(true));
        obj.insert("missingPolls".to_string(), json!(0));
        obj.insert(
            "lastSeenAt".to_string(),
            Value::String(received_at.to_rfc3339()),
        );

        let health = classify_transceiver_health(&obj, admin_up);
        obj.insert("health".to_string(), Value::String(health.to_string()));

        let rx_dbm = current_rx_power_dbm(&obj);
        let history = update_rx_power_history(
            prev.as_ref().and_then(|p| p.get("rxPowerHistory")),
            rx_dbm,
            received_at,
        );
        obj.insert("rxPowerHistory".to_string(), Value::Array(history));
        merged_by_idx.insert(idx, Value::Object(obj));
    }

    // Carry forward previously seen optics that were absent on this poll.
    for (idx, prev_val) in prev_by_idx {
        let mut obj = prev_val.as_object().cloned().unwrap_or_default();
        let (_, _, admin_up) = iface_meta.get(&idx).cloned().unwrap_or((None, None, None));
        if walk_failed {
            // Walk failed: preserve previous state untouched rather than incrementing missingPolls.
            merged_by_idx.insert(idx, Value::Object(obj));
            continue;
        }
        let prev_missing = obj.get("missingPolls").and_then(Value::as_u64).unwrap_or(0);
        let next_missing = if admin_up == Some(false) {
            prev_missing
        } else {
            prev_missing.saturating_add(1)
        };
        obj.insert("isPresent".to_string(), Value::Bool(false));
        obj.insert("missingPolls".to_string(), json!(next_missing));
        let health = if admin_up == Some(false) {
            "PortDisabled"
        } else if next_missing >= TRANSCEIVER_MISSING_CONFIRMATION_POLLS {
            "NotDetected"
        } else {
            obj.get("health")
                .and_then(Value::as_str)
                .unwrap_or("NotJudged")
        };
        obj.insert("health".to_string(), Value::String(health.to_string()));
        merged_by_idx.insert(idx, Value::Object(obj));
    }

    let mut ordered: Vec<(i64, Value)> = merged_by_idx.into_iter().collect();
    ordered.sort_by_key(|(idx, _)| *idx);
    let arr: Vec<Value> = ordered.into_iter().map(|(_, v)| v).collect();

    if let Some(resp_obj) = snmp_response.as_object_mut() {
        resp_obj.insert("transceivers".to_string(), Value::Array(arr.clone()));
    }
    Value::Array(arr)
}
