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

fn has_active_fault(optic: &Map<String, Value>) -> bool {
    match optic.get("faults") {
        Some(Value::Array(arr)) => arr
            .iter()
            .any(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())),
        Some(Value::Object(map)) => {
            map.get("rxLossOfSignal") == Some(&Value::Bool(true))
                || map.get("txFault") == Some(&Value::Bool(true))
        }
        _ => false,
    }
}

/// Normalizes a transceiver health enum value to Node's canonical camelCase wire spelling
/// (`TransceiverHealth` in `SnmpTransceiver.ts:172-189`), accepting legacy PascalCase.
pub fn normalize_transceiver_health(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "healthy" => "healthy",
        "warning" => "warning",
        "alarm" => "alarm",
        "notdetected" => "notDetected",
        "portdisabled" => "portDisabled",
        "notjudged" => "notJudged",
        _ => "notJudged",
    }
}

/// Classifies health of a present transceiver from its fault flags and DOM measurements
/// & thresholds (`TransceiverHealthUtil.getHealth`), honoring port admin status
/// (`portDisabled` when admin-down).
pub fn classify_transceiver_health(
    optic: &Map<String, Value>,
    admin_up: Option<bool>,
) -> &'static str {
    if admin_up == Some(false) {
        return "portDisabled";
    }
    if has_active_fault(optic) {
        return "alarm";
    }
    let Some(meas) = optic.get("measurements").and_then(Value::as_object) else {
        return "notJudged";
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
        // Wire contract nests thresholds under `m.thresholds` (`SnmpTransceiver.ts:99-102`);
        // also accept legacy flat thresholds on `m`.
        let thresh = m.get("thresholds").and_then(Value::as_object).unwrap_or(m);
        let high_alarm = finite_f64(thresh.get("highAlarm"));
        let low_alarm = finite_f64(thresh.get("lowAlarm"));
        let high_warn = finite_f64(thresh.get("highWarning"));
        let low_warn = finite_f64(thresh.get("lowWarning"));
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
                return "alarm";
            }
            if high_warn.is_some_and(|h| val >= h) || low_warn.is_some_and(|l| val <= l) {
                saw_warning = true;
            }
        }
    }

    if !judged_any {
        "notJudged"
    } else if saw_warning {
        "warning"
    } else {
        "healthy"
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

fn parse_rx_power_history(
    prev_history: Option<&Value>,
) -> Option<(NaiveDate, Vec<Option<f64>>, u64)> {
    match prev_history? {
        Value::Object(obj) => {
            let first_day =
                NaiveDate::parse_from_str(obj.get("firstDay")?.as_str()?.trim(), "%Y-%m-%d")
                    .ok()?;
            let arr = obj.get("dailyAverageDbm")?.as_array()?;
            if arr.is_empty() {
                return None;
            }
            let days: Vec<Option<f64>> = arr
                .iter()
                .map(|v| {
                    if v.is_null() {
                        None
                    } else {
                        finite_f64(Some(v))
                    }
                })
                .collect();
            let last_day_samples = obj
                .get("lastDaySamples")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            Some((first_day, days, last_day_samples))
        }
        // Legacy array shape `[{ date, avgDbm, sampleCount }]`: migrate cleanly to canonical object.
        Value::Array(arr) => {
            let mut entries: Vec<(NaiveDate, f64, u64)> = Vec::new();
            for item in arr {
                let Some(day) = item.get("date").and_then(Value::as_str) else {
                    continue;
                };
                let Ok(parsed) = NaiveDate::parse_from_str(day.trim(), "%Y-%m-%d") else {
                    continue;
                };
                let Some(avg) = finite_f64(
                    item.get("avgDbm")
                        .or_else(|| item.get("averageDbm"))
                        .or_else(|| item.get("value")),
                ) else {
                    continue;
                };
                let samples = item
                    .get("sampleCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .max(1);
                entries.push((parsed, avg, samples));
            }
            if entries.is_empty() {
                return None;
            }
            entries.sort_by_key(|(d, _, _)| *d);
            // Keep latest entry per date.
            let mut deduped: Vec<(NaiveDate, f64, u64)> = Vec::with_capacity(entries.len());
            for entry in entries {
                if let Some(last) = deduped.last_mut() {
                    if last.0 == entry.0 {
                        *last = entry;
                        continue;
                    }
                }
                deduped.push(entry);
            }
            let first_day = deduped.first()?.0;
            let last_day = deduped.last()?.0;
            let span = (last_day - first_day).num_days();
            if !(0..=3650).contains(&span) {
                let (d, avg, cnt) = *deduped.last()?;
                return Some((d, vec![Some(round_dp(avg, 3))], cnt));
            }
            let mut days = vec![None; (span as usize) + 1];
            for (d, avg, _) in &deduped {
                let offset = (*d - first_day).num_days() as usize;
                days[offset] = Some(round_dp(*avg, 3));
            }
            let last_day_samples = deduped.last()?.2;
            Some((first_day, days, last_day_samples))
        }
        _ => None,
    }
}

fn serialize_rx_power_history(
    first_day: NaiveDate,
    days: &[Option<f64>],
    last_day_samples: u64,
) -> Value {
    json!({
        "firstDay": first_day.format("%Y-%m-%d").to_string(),
        "dailyAverageDbm": days
            .iter()
            .map(|d| d.map(|v| json!(v)).unwrap_or(Value::Null))
            .collect::<Vec<Value>>(),
        "lastDaySamples": last_day_samples,
    })
}

fn update_rx_power_history(
    prev_history: Option<&Value>,
    rx_dbm: Option<f64>,
    now: DateTime<Utc>,
) -> Option<Value> {
    let parsed = parse_rx_power_history(prev_history);
    let Some(val) = rx_dbm else {
        return parsed.map(|(first_day, days, samples)| {
            serialize_rx_power_history(first_day, &days, samples)
        });
    };

    let today = now.date_naive();
    let value = round_dp(val, 3);

    let Some((mut first_day, mut days, mut last_day_samples)) = parsed else {
        return Some(serialize_rx_power_history(today, &[Some(value)], 1));
    };

    let last_day = first_day + ChronoDuration::days((days.len() - 1) as i64);
    let gap = (today - last_day).num_days();
    if gap < 0 {
        return Some(serialize_rx_power_history(
            first_day,
            &days,
            last_day_samples,
        ));
    }

    if gap == 0 {
        if let Some(last_slot) = days.last_mut() {
            match *last_slot {
                Some(avg) if last_day_samples > 0 => {
                    let next_samples = last_day_samples + 1;
                    *last_slot = Some(round_dp(
                        (avg * (last_day_samples as f64) + value) / (next_samples as f64),
                        3,
                    ));
                    last_day_samples = next_samples;
                }
                _ => {
                    *last_slot = Some(value);
                    last_day_samples = 1;
                }
            }
        }
    } else if gap > RX_POWER_HISTORY_DAYS {
        return Some(serialize_rx_power_history(today, &[Some(value)], 1));
    } else {
        for _ in 1..gap {
            days.push(None);
        }
        days.push(Some(value));
        last_day_samples = 1;
    }

    let max_entries = (RX_POWER_HISTORY_DAYS + 1) as usize;
    while days.len() > max_entries {
        days.remove(0);
        first_day += ChronoDuration::days(1);
    }
    while days.len() > 1 && days[0].is_none() {
        days.remove(0);
        first_day += ChronoDuration::days(1);
    }

    Some(serialize_rx_power_history(
        first_day,
        &days,
        last_day_samples,
    ))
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

        // Start a fresh RX power history if the serial number shows the optic was swapped.
        let prev_serial = prev
            .as_ref()
            .and_then(|p| p.get("serialNumber"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let curr_serial = obj
            .get("serialNumber")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let is_same_optic = match (prev_serial, curr_serial) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };

        let rx_dbm = current_rx_power_dbm(&obj);
        let prev_hist = is_same_optic
            .then(|| prev.as_ref().and_then(|p| p.get("rxPowerHistory")))
            .flatten();
        if let Some(history) = update_rx_power_history(prev_hist, rx_dbm, received_at) {
            obj.insert("rxPowerHistory".to_string(), history);
        } else {
            obj.remove("rxPowerHistory");
        }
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
            "portDisabled"
        } else if next_missing >= TRANSCEIVER_MISSING_CONFIRMATION_POLLS {
            "notDetected"
        } else {
            obj.get("health")
                .and_then(Value::as_str)
                .map(normalize_transceiver_health)
                .unwrap_or("notJudged")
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
