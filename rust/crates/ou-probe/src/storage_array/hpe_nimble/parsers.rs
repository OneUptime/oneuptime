//! HPE Nimble / Alletra 5000/6000 pure response structs and parsers.

use super::*;

// ---------------- Pure parsers ----------------

#[derive(Debug, Clone)]
pub(super) struct NimbleIdentity {
    pub(super) identifier: String,
    pub(super) group_id: Option<String>,
    pub(super) serial_number: Option<String>,
    pub(super) name: String,
    pub(super) model: Option<String>,
    pub(super) os_version: Option<String>,
    pub(super) array_count: usize,
}

#[derive(Debug, Clone)]
pub(super) struct NimbleCapacity {
    pub(super) total_bytes: Option<f64>,
    pub(super) used_bytes: Option<f64>,
    pub(super) free_bytes: Option<f64>,
    pub(super) snapshot_used_bytes: Option<f64>,
    pub(super) used_percent: Option<f64>,
    pub(super) data_reduction_ratio: Option<f64>,
    pub(super) compression_ratio: Option<f64>,
    pub(super) dedupe_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct NimblePool {
    pub(super) name: String,
    pub(super) status: String,
    pub(super) all_flash: Option<bool>,
    pub(super) dedupe_enabled: Option<bool>,
    pub(super) total_bytes: Option<f64>,
    pub(super) used_bytes: Option<f64>,
    pub(super) used_percent: Option<f64>,
    pub(super) volume_count: f64,
}

#[derive(Debug, Clone)]
pub(super) struct NimbleVolume {
    pub(super) name: String,
    pub(super) serial_number: Option<String>,
    pub(super) pool: Option<String>,
    pub(super) status: String,
    pub(super) provisioning_type: String,
    pub(super) perf_policy: Option<String>,
    pub(super) capacity_bytes: Option<f64>,
    pub(super) used_bytes: Option<f64>,
    pub(super) snapshot_used_bytes: Option<f64>,
    pub(super) data_reduction_ratio: Option<f64>,
    pub(super) read_latency_usec: Option<f64>,
    pub(super) write_latency_usec: Option<f64>,
    pub(super) read_iops: Option<f64>,
    pub(super) write_iops: Option<f64>,
    pub(super) read_bytes_per_sec: Option<f64>,
    pub(super) write_bytes_per_sec: Option<f64>,
    pub(super) mapped_initiator_groups: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) struct NimbleArrayPerf {
    pub(super) read_latency_usec: Option<f64>,
    pub(super) write_latency_usec: Option<f64>,
    pub(super) read_iops: f64,
    pub(super) write_iops: f64,
    pub(super) read_bytes_per_sec: f64,
    pub(super) write_bytes_per_sec: f64,
}

#[derive(Debug, Clone)]
pub(super) struct NimbleHost {
    pub(super) name: String,
    pub(super) protocol: Option<String>,
    pub(super) initiator_count: f64,
    pub(super) volume_count: f64,
    pub(super) status: &'static str,
}

#[derive(Debug, Clone)]
pub(super) struct NimbleController {
    pub(super) name: String,
    pub(super) array_name: Option<String>,
    pub(super) status: String,
    pub(super) status_detail: String,
    pub(super) model: Option<String>,
    pub(super) os_version: Option<String>,
    pub(super) temperature_celsius: Option<f64>,
    pub(super) is_unhealthy: bool,
}

#[derive(Debug, Clone)]
pub(super) struct NimbleDisk {
    pub(super) name: String,
    pub(super) array_name: Option<String>,
    pub(super) status: String,
    pub(super) status_detail: Option<String>,
    pub(super) disk_type: Option<String>,
    pub(super) capacity_bytes: Option<f64>,
    pub(super) model: Option<String>,
    pub(super) firmware: Option<String>,
    pub(super) position: Option<String>,
    pub(super) temperature_celsius: Option<f64>,
    pub(super) is_unhealthy: bool,
}

#[derive(Debug, Clone)]
pub(super) struct NimbleShelf {
    pub(super) name: String,
    pub(super) array_name: Option<String>,
    pub(super) status: String,
    pub(super) status_detail: Option<String>,
    pub(super) model: Option<String>,
    pub(super) position: Option<String>,
    pub(super) temperature_celsius: Option<f64>,
    pub(super) is_unhealthy: bool,
}

#[derive(Debug, Clone)]
pub(super) struct NimblePort {
    pub(super) name: String,
    pub(super) array_name: Option<String>,
    pub(super) status: String,
    pub(super) protocol: &'static str,
    pub(super) port_type: Option<String>,
    pub(super) in_use: bool,
    pub(super) speed_bytes_per_sec: Option<f64>,
    pub(super) is_offline: bool,
}

#[derive(Debug, Clone)]
pub(super) struct NimblePartner {
    pub(super) name: String,
    pub(super) target: Option<String>,
    pub(super) partner_type: Option<String>,
    pub(super) status: &'static str,
    pub(super) status_detail: Option<String>,
    pub(super) paused: bool,
    pub(super) is_unhealthy: bool,
}

#[derive(Debug, Clone)]
pub(super) struct NimbleAlarm {
    pub(super) id: String,
    pub(super) severity: &'static str,
    pub(super) category: Option<String>,
    pub(super) object_name: Option<String>,
    pub(super) description: String,
}

pub(super) struct NimbleReading {
    pub(super) identity: NimbleIdentity,
    pub(super) capacity: NimbleCapacity,
    pub(super) pools: Vec<NimblePool>,
    pub(super) volumes: Vec<NimbleVolume>,
    pub(super) hosts: Vec<NimbleHost>,
    pub(super) controllers: Vec<NimbleController>,
    pub(super) disks: Vec<NimbleDisk>,
    pub(super) shelves: Vec<NimbleShelf>,
    pub(super) ports: Vec<NimblePort>,
    pub(super) partners: Vec<NimblePartner>,
    pub(super) alarms: Vec<NimbleAlarm>,
    pub(super) array_perf: Option<NimbleArrayPerf>,
    pub(super) listed_endpoints: Vec<&'static str>,
}

pub(super) fn non_neg(val: Option<&Value>) -> Option<f64> {
    json_to_f64(val).filter(|n| *n >= 0.0)
}

pub(super) fn valid_ratio(val: Option<&Value>) -> Option<f64> {
    json_to_f64(val)
        .filter(|n| *n > 0.0 && *n <= MAX_VALID_RATIO)
        .map(|n| (n * 100.0).round() / 100.0)
}

pub(super) fn valid_temp(val: Option<&Value>) -> Option<f64> {
    json_to_f64(val).filter(|n| *n > 0.0 && *n <= 150.0)
}

pub(crate) fn sanitize_storage_identifier(candidates: &[Option<&str>]) -> Option<String> {
    for cand in candidates.iter().flatten() {
        let mut collapsed = String::new();
        let mut prev_dash = false;
        for ch in cand.trim().chars() {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                collapsed.push(ch);
                prev_dash = false;
            } else if !prev_dash {
                collapsed.push('-');
                prev_dash = true;
            }
        }
        let trimmed: String = collapsed
            .trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
            .chars()
            .take(64)
            .collect();
        if let Some(first) = trimmed.chars().next() {
            if first.is_ascii_alphanumeric()
                && trimmed
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            {
                return Some(trimmed);
            }
        }
    }
    None
}

pub(super) fn parse_nimble_os_version(raw: Option<String>) -> Option<String> {
    let s = raw?;
    let mut parts = Vec::new();
    let mut current = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            current.push(ch);
        } else if ch == '.' && !current.is_empty() && parts.len() < 3 {
            parts.push(std::mem::take(&mut current));
        } else {
            break;
        }
    }
    if !current.is_empty() && parts.len() < 4 {
        parts.push(current);
    }
    if parts.len() >= 2 {
        Some(parts.join("."))
    } else {
        Some(s)
    }
}

pub(super) fn read_group_and_capacity(
    groups: &[JsonObj],
    arrays: &[JsonObj],
) -> Option<(NimbleIdentity, NimbleCapacity)> {
    let group = groups.first();
    let leader = arrays
        .iter()
        .find(|a| json_to_text(a.get("role")).is_some_and(|r| r.eq_ignore_ascii_case("leader")))
        .or_else(|| arrays.first());
    if group.is_none() && leader.is_none() {
        return None;
    }

    let group_id = group.and_then(|g| json_to_text(g.get("id")));
    let serial_number = leader
        .and_then(|l| json_to_text(l.get("serial")))
        .or_else(|| group.and_then(|g| json_to_text(g.get("serial"))));
    let raw_name = group
        .and_then(|g| json_to_text(g.get("name")))
        .or_else(|| leader.and_then(|l| json_to_text(l.get("name"))))
        .or_else(|| leader.and_then(|l| json_to_text(l.get("full_name"))));
    let identifier = sanitize_storage_identifier(&[
        serial_number.as_deref(),
        raw_name.as_deref(),
        group_id.as_deref(),
    ])?;

    let model = leader
        .and_then(|l| json_to_text(l.get("extended_model")))
        .or_else(|| leader.and_then(|l| json_to_text(l.get("model"))))
        .or_else(|| group.and_then(|g| json_to_text(g.get("model"))));
    let os_version = parse_nimble_os_version(
        group
            .and_then(|g| json_to_text(g.get("version_current")))
            .or_else(|| leader.and_then(|l| json_to_text(l.get("version")))),
    );

    let (mut sum_total, mut saw_total) = (0.0, false);
    let (mut sum_used, mut saw_used) = (0.0, false);
    let (mut sum_snap, mut saw_snap) = (0.0, false);
    let (mut sum_avail, mut saw_avail) = (0.0, false);

    for arr in arrays {
        if let Some(c) = non_neg(arr.get("usable_capacity_bytes")) {
            sum_total += c;
            saw_total = true;
        }
        let vol_u = non_neg(arr.get("vol_usage_bytes"));
        let snap_u = non_neg(arr.get("snap_usage_bytes"));
        if let Some(d) = non_neg(arr.get("usage")) {
            sum_used += d;
            saw_used = true;
        } else if vol_u.is_some() || snap_u.is_some() {
            sum_used += vol_u.unwrap_or(0.0) + snap_u.unwrap_or(0.0);
            saw_used = true;
        }
        if let Some(s) = snap_u {
            sum_snap += s;
            saw_snap = true;
        }
        if let Some(av) = non_neg(arr.get("available_bytes")) {
            sum_avail += av;
            saw_avail = true;
        }
    }

    let group_total = group.and_then(|g| non_neg(g.get("usable_capacity_bytes")));
    let group_vol_used = group.and_then(|g| {
        non_neg(g.get("compressed_vol_usage_bytes"))
            .or_else(|| non_neg(g.get("vol_usage_compressed_bytes")))
    });
    let group_snap_used = group.and_then(|g| {
        non_neg(g.get("compressed_snap_usage_bytes"))
            .or_else(|| non_neg(g.get("snap_usage_compressed_bytes")))
    });
    let group_used = if group_vol_used.is_some() || group_snap_used.is_some() {
        Some(group_vol_used.unwrap_or(0.0) + group_snap_used.unwrap_or(0.0))
    } else {
        group.and_then(|g| non_neg(g.get("usage")))
    };

    let total_bytes = group_total.or(saw_total.then_some(sum_total));
    let snapshot_used_bytes = group_snap_used.or(saw_snap.then_some(sum_snap));
    let used_bytes = group_used.or_else(|| {
        if saw_used {
            Some(sum_used)
        } else if let (Some(t), true) = (total_bytes, saw_avail) {
            Some((t - sum_avail).max(0.0))
        } else {
            None
        }
    });
    let free_bytes = match (total_bytes, used_bytes) {
        (Some(t), Some(u)) => Some((t - u).max(0.0)),
        _ if saw_avail => Some(sum_avail),
        _ => None,
    };
    let used_percent = match (total_bytes.filter(|t| *t > 0.0), used_bytes) {
        (Some(t), Some(u)) => Some(((u / t) * 10_000.0).round() / 100.0),
        _ => None,
    };

    let compression_ratio = group
        .and_then(|g| valid_ratio(g.get("compression_ratio")))
        .or_else(|| group.and_then(|g| valid_ratio(g.get("savings_compression"))))
        .or_else(|| leader.and_then(|l| valid_ratio(l.get("vol_compression"))));
    let dedupe_ratio = group
        .and_then(|g| valid_ratio(g.get("dedupe_ratio")))
        .or_else(|| group.and_then(|g| valid_ratio(g.get("savings_dedupe"))));
    let mut drr = group
        .and_then(|g| valid_ratio(g.get("data_reduction_ratio")))
        .or_else(|| group.and_then(|g| valid_ratio(g.get("savings_data_reduction"))));
    if drr.is_none() {
        let uv = group.and_then(|g| non_neg(g.get("vol_usage_uncompressed_bytes")));
        let us = group.and_then(|g| non_neg(g.get("snap_usage_uncompressed_bytes")));
        if (uv.is_some() || us.is_some()) && used_bytes.is_some_and(|u| u > 0.0) {
            let ratio = (uv.unwrap_or(0.0) + us.unwrap_or(0.0)) / used_bytes.unwrap_or(1.0);
            if ratio > 0.0 && ratio <= MAX_VALID_RATIO {
                drr = Some((ratio * 100.0).round() / 100.0);
            }
        } else if let (Some(c), Some(d)) = (compression_ratio, dedupe_ratio) {
            let prod = c * d;
            if prod > 0.0 && prod <= MAX_VALID_RATIO {
                drr = Some((prod * 100.0).round() / 100.0);
            }
        } else {
            drr = compression_ratio.or(dedupe_ratio);
        }
    }

    Some((
        NimbleIdentity {
            name: raw_name.unwrap_or_else(|| identifier.clone()),
            identifier,
            group_id,
            serial_number,
            model,
            os_version,
            array_count: arrays.len().max(1),
        },
        NimbleCapacity {
            total_bytes,
            used_bytes,
            free_bytes,
            snapshot_used_bytes,
            used_percent,
            data_reduction_ratio: drr,
            compression_ratio,
            dedupe_ratio,
        },
    ))
}

pub(super) fn read_pool(raw: &JsonObj) -> Option<NimblePool> {
    let name = json_to_text(raw.get("name"))?;
    let total_bytes = non_neg(raw.get("capacity"));
    let free_bytes = non_neg(raw.get("free_space"));
    let used_bytes = non_neg(raw.get("usage")).or_else(|| match (total_bytes, free_bytes) {
        (Some(t), Some(f)) => Some((t - f).max(0.0)),
        _ => None,
    });
    let used_percent = match (total_bytes.filter(|t| *t > 0.0), used_bytes) {
        (Some(t), Some(u)) => Some(((u / t) * 10_000.0).round() / 100.0),
        _ => None,
    };
    let status = if json_to_bool(raw.get("usage_valid")) == Some(false) {
        "degraded"
    } else {
        "online"
    };
    Some(NimblePool {
        name,
        status: status.to_string(),
        all_flash: json_to_bool(raw.get("all_flash")),
        dedupe_enabled: json_to_bool(raw.get("dedupe_enabled")),
        total_bytes,
        used_bytes,
        used_percent,
        volume_count: non_neg(raw.get("vol_count")).unwrap_or(0.0).round(),
    })
}

pub(super) fn read_volume(raw: &JsonObj) -> Option<NimbleVolume> {
    let name = json_to_text(raw.get("name"))?;
    let capacity_bytes = non_neg(raw.get("size")).map(|m| (m * MIB_TO_BYTES).round());
    let vol_used = non_neg(raw.get("vol_usage_compressed_bytes"));
    let snap_used = non_neg(raw.get("snap_usage_compressed_bytes"));
    let total_usage = non_neg(raw.get("total_usage_bytes")).or_else(|| {
        if vol_used.is_some() || snap_used.is_some() {
            Some(vol_used.unwrap_or(0.0) + snap_used.unwrap_or(0.0))
        } else {
            None
        }
    });
    let mut drr = valid_ratio(raw.get("data_reduction_ratio"))
        .or_else(|| valid_ratio(raw.get("compression_ratio")));
    if drr.is_none() {
        if let (Some(vu), Some(uncomp)) = (
            vol_used.filter(|v| *v > 0.0),
            non_neg(raw.get("vol_usage_uncompressed_bytes")).filter(|v| *v > 0.0),
        ) {
            let r = uncomp / vu;
            if r > 0.0 && r <= MAX_VALID_RATIO {
                drr = Some((r * 100.0).round() / 100.0);
            }
        }
    }
    let status = if let Some(vs) = json_to_text(raw.get("vol_state")) {
        vs.to_ascii_lowercase()
    } else if json_to_bool(raw.get("online")) == Some(false) {
        "offline".to_string()
    } else {
        "online".to_string()
    };
    let mut prov = vec![
        if json_to_bool(raw.get("thinly_provisioned")) == Some(false) {
            "Thick"
        } else {
            "Thin"
        },
    ];
    if json_to_bool(raw.get("dedupe_enabled")) == Some(true) {
        prov.push("Dedup");
    }
    let stats = raw.get("avg_stats_last_5mins").and_then(Value::as_object);
    let mut mapped = BTreeSet::new();
    for acl in raw
        .get("access_control_records")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(ig) = acl
            .as_object()
            .and_then(|a| json_to_text(a.get("initiator_group_name")))
        {
            mapped.insert(ig);
        }
    }
    Some(NimbleVolume {
        name,
        serial_number: json_to_text(raw.get("serial_number")),
        pool: json_to_text(raw.get("pool_name")),
        status,
        provisioning_type: prov.join(" · "),
        perf_policy: json_to_text(raw.get("perfpolicy_name")),
        capacity_bytes,
        used_bytes: total_usage,
        snapshot_used_bytes: snap_used,
        data_reduction_ratio: drr,
        read_latency_usec: stats.and_then(|s| non_neg(s.get("read_latency"))),
        write_latency_usec: stats.and_then(|s| non_neg(s.get("write_latency"))),
        read_iops: stats.and_then(|s| non_neg(s.get("read_iops"))),
        write_iops: stats.and_then(|s| non_neg(s.get("write_iops"))),
        read_bytes_per_sec: stats.and_then(|s| non_neg(s.get("read_throughput"))),
        write_bytes_per_sec: stats.and_then(|s| non_neg(s.get("write_throughput"))),
        mapped_initiator_groups: mapped.into_iter().collect(),
    })
}

pub(super) fn aggregate_array_perf(volumes: &[NimbleVolume]) -> Option<NimbleArrayPerf> {
    let mut saw = false;
    let (mut r_iops, mut w_iops, mut r_bps, mut w_bps) = (0.0, 0.0, 0.0, 0.0);
    let (mut wr_lat, mut wr_w, mut ww_lat, mut ww_w) = (0.0, 0.0, 0.0, 0.0);
    let (mut ur_sum, mut ur_cnt, mut uw_sum, mut uw_cnt) = (0.0, 0usize, 0.0, 0usize);
    for v in volumes {
        if v.read_iops.is_none()
            && v.write_iops.is_none()
            && v.read_latency_usec.is_none()
            && v.write_latency_usec.is_none()
            && v.read_bytes_per_sec.is_none()
            && v.write_bytes_per_sec.is_none()
        {
            continue;
        }
        saw = true;
        let ri = v.read_iops.unwrap_or(0.0);
        let wi = v.write_iops.unwrap_or(0.0);
        r_iops += ri;
        w_iops += wi;
        r_bps += v.read_bytes_per_sec.unwrap_or(0.0);
        w_bps += v.write_bytes_per_sec.unwrap_or(0.0);
        if let Some(rl) = v.read_latency_usec {
            if ri > 0.0 {
                wr_lat += rl * ri;
                wr_w += ri;
            }
            ur_sum += rl;
            ur_cnt += 1;
        }
        if let Some(wl) = v.write_latency_usec {
            if wi > 0.0 {
                ww_lat += wl * wi;
                ww_w += wi;
            }
            uw_sum += wl;
            uw_cnt += 1;
        }
    }
    if !saw {
        return None;
    }
    let read_latency_usec = if wr_w > 0.0 {
        Some(((wr_lat / wr_w) * 100.0).round() / 100.0)
    } else if ur_cnt > 0 {
        Some(((ur_sum / ur_cnt as f64) * 100.0).round() / 100.0)
    } else {
        None
    };
    let write_latency_usec = if ww_w > 0.0 {
        Some(((ww_lat / ww_w) * 100.0).round() / 100.0)
    } else if uw_cnt > 0 {
        Some(((uw_sum / uw_cnt as f64) * 100.0).round() / 100.0)
    } else {
        None
    };
    Some(NimbleArrayPerf {
        read_latency_usec,
        write_latency_usec,
        read_iops: (r_iops * 100.0).round() / 100.0,
        write_iops: (w_iops * 100.0).round() / 100.0,
        read_bytes_per_sec: r_bps.round(),
        write_bytes_per_sec: w_bps.round(),
    })
}

pub(super) fn read_host(raw: &JsonObj, vol_counts: &HashMap<String, usize>) -> Option<NimbleHost> {
    let name = json_to_text(raw.get("name"))?;
    let iscsi_cnt = raw
        .get("iscsi_initiators")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let fc_cnt = raw
        .get("fc_initiators")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let raw_proto = json_to_text(raw.get("access_protocol"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let protocol = match raw_proto.as_str() {
        "fc" => Some("FC".to_string()),
        "iscsi" => Some("iSCSI".to_string()),
        "" if fc_cnt > 0 => Some("FC".to_string()),
        "" if iscsi_cnt > 0 => Some("iSCSI".to_string()),
        "" => None,
        other => Some(other.to_ascii_uppercase()),
    };
    let volume_count = vol_counts.get(&name).copied().unwrap_or(0) as f64;
    Some(NimbleHost {
        name,
        protocol,
        initiator_count: (iscsi_cnt + fc_cnt) as f64,
        volume_count,
        status: "online",
    })
}

pub(super) fn is_nimble_health_ok(value: Option<&str>) -> bool {
    let Some(v) = value else {
        return true;
    };
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "ok" | "okay"
            | "normal"
            | "power_ok"
            | "power_okay"
            | "fan_ok"
            | "fan_okay"
            | "temp_ok"
            | "temperature_ok"
            | "temperature_okay"
            | "not_applicable"
            | "na"
    )
}

pub(super) fn max_sensor_temp(val: Option<&Value>) -> Option<f64> {
    let mut peak: Option<f64> = None;
    for sensor in val.and_then(Value::as_array).into_iter().flatten() {
        let Some(obj) = sensor.as_object() else {
            continue;
        };
        let t = valid_temp(obj.get("current_value"))
            .or_else(|| valid_temp(obj.get("value")))
            .or_else(|| valid_temp(obj.get("temperature")));
        if let Some(temp) = t {
            peak = Some(peak.map_or(temp, |p| p.max(temp)));
        }
    }
    peak
}

pub(super) fn has_fail_or_crit(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("fail") || lower.contains("crit")
}

pub(super) fn read_controller(raw: &JsonObj, multi_array: bool) -> Option<NimbleController> {
    let short_name =
        json_to_text(raw.get("name")).or_else(|| json_to_text(raw.get("ctrlr_side")))?;
    let array_name = json_to_text(raw.get("array_name"));
    let lower_short = short_name.to_ascii_lowercase();
    let has_prefix = lower_short == "controller"
        || (lower_short.starts_with("controller")
            && lower_short
                .as_bytes()
                .get("controller".len())
                .is_some_and(|b| !b.is_ascii_alphanumeric() && *b != b'_'));
    let base_name = if has_prefix {
        short_name
    } else {
        format!("Controller {short_name}")
    };
    let name = match (&array_name, multi_array) {
        (Some(an), true) => format!("{an} / {base_name}"),
        _ => base_name,
    };

    let raw_state = json_to_text(raw.get("state"))
        .unwrap_or_else(|| "active".to_string())
        .to_ascii_lowercase();
    let mut issues = Vec::new();
    for (field, prefix) in [
        ("power_status", "power"),
        ("fan_status", "fan"),
        ("temp_status", "temp"),
    ] {
        if let Some(v) = json_to_text(raw.get(field)) {
            if !is_nimble_health_ok(Some(&v)) {
                issues.push(format!("{prefix}: {v}"));
            }
        }
    }
    let nvdimm = json_to_text(raw.get("nvdimm_status"))
        .or_else(|| json_to_text(raw.get("nvdimm_battery_status")))
        .or_else(|| json_to_text(raw.get("battery_status")));
    if let Some(v) = nvdimm {
        if !is_nimble_health_ok(Some(&v)) {
            issues.push(format!("nvdimm: {v}"));
        }
    }

    let bad_state = !matches!(raw_state.as_str(), "active" | "standby" | "online");
    let is_unhealthy = bad_state || !issues.is_empty();
    let status = if matches!(raw_state.as_str(), "none" | "offline" | "failed") {
        "offline".to_string()
    } else if issues.iter().any(|i| has_fail_or_crit(i)) {
        "failed".to_string()
    } else if is_unhealthy {
        if raw_state == "solo" {
            "solo".to_string()
        } else {
            "degraded".to_string()
        }
    } else {
        raw_state.clone()
    };

    let mut chars = raw_state.chars();
    let state_label = match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    };
    let status_detail = if issues.is_empty() {
        state_label
    } else {
        format!("{state_label} · {}", issues.join(", "))
    };

    Some(NimbleController {
        name,
        array_name,
        status,
        status_detail,
        model: json_to_text(raw.get("model")),
        os_version: parse_nimble_os_version(json_to_text(raw.get("version"))),
        temperature_celsius: max_sensor_temp(raw.get("temperature_sensors")),
        is_unhealthy,
    })
}

pub(super) fn read_disk(raw: &JsonObj, multi_array: bool) -> Option<NimbleDisk> {
    let slot = json_to_text(raw.get("slot"));
    let serial = json_to_text(raw.get("serial"));
    let id_text = json_to_text(raw.get("id"));
    let array_name = json_to_text(raw.get("array_name"));
    let shelf_loc = json_to_text(raw.get("shelf_location"));
    let base_label = match (&slot, &shelf_loc) {
        (Some(sl), Some(loc)) => format!("{loc} Slot {sl}"),
        (Some(sl), None) => format!("Slot {sl}"),
        (None, _) => serial.or(id_text)?,
    };
    let name = match (&array_name, multi_array) {
        (Some(an), true) => format!("{an} / {base_label}"),
        _ => base_label,
    };
    let raw_state = json_to_text(raw.get("state"))
        .unwrap_or_else(|| "in use".to_string())
        .to_ascii_lowercase();
    let raid_state = json_to_text(raw.get("raid_state"))
        .unwrap_or_else(|| "okay".to_string())
        .to_ascii_lowercase();
    let is_crit = |s: &str| matches!(s, "failed" | "t_fail" | "removed" | "absent" | "faulty");
    let is_warn = |s: &str| matches!(s, "foreign" | "degraded" | "resynchronizing" | "rebuilding");
    let (status, is_unhealthy) = if is_crit(&raw_state)
        || is_crit(&raid_state)
        || is_warn(&raw_state)
        || is_warn(&raid_state)
    {
        let st = if raw_state == "in use" || raw_state == "valid" {
            raid_state.clone()
        } else {
            raw_state.clone()
        };
        (st, true)
    } else {
        let st = if raw_state == "valid" || raw_state == "in use" {
            "online".to_string()
        } else {
            raw_state.clone()
        };
        (st, false)
    };
    let is_dfc = json_to_bool(raw.get("is_dfc")) == Some(true);
    let disk_type = json_to_text(raw.get("type")).map(|t| {
        if is_dfc {
            format!("{} Cache", t.to_ascii_uppercase())
        } else {
            t.to_ascii_uppercase()
        }
    });
    let status_detail =
        (!raid_state.is_empty() && raid_state != "n/a").then(|| format!("RAID: {raid_state}"));
    let position = match (shelf_loc, slot) {
        (Some(loc), Some(sl)) => Some(format!("{loc} Slot {sl}")),
        (Some(loc), None) => Some(loc),
        (None, Some(sl)) => Some(format!("Slot {sl}")),
        (None, None) => None,
    };
    Some(NimbleDisk {
        name,
        array_name,
        status,
        status_detail,
        disk_type,
        capacity_bytes: non_neg(raw.get("size")),
        model: json_to_text(raw.get("model")),
        firmware: json_to_text(raw.get("firmware_version")),
        position,
        temperature_celsius: valid_temp(raw.get("temperature")),
        is_unhealthy,
    })
}

pub(super) fn read_shelf(raw: &JsonObj, multi_array: bool) -> Option<NimbleShelf> {
    let base_name = json_to_text(raw.get("shelf_serial"))
        .map(|s| format!("Shelf {s}"))
        .or_else(|| json_to_text(raw.get("id")).map(|id| format!("Shelf {id}")))?;
    let array_name = json_to_text(raw.get("array_name"));
    let chassis_type = json_to_text(raw.get("chassis_type"));
    let name = match (&array_name, multi_array) {
        (Some(an), true) => format!("{an} / {base_name}"),
        _ => base_name,
    };
    let mut issues = Vec::new();
    if let Some(v) = json_to_text(raw.get("status")) {
        if !is_nimble_health_ok(Some(&v)) {
            issues.push(v);
        }
    }
    for (field, label) in [
        ("psu_overall_status", "PSU"),
        ("fan_overall_status", "Fan"),
        ("temp_overall_status", "Temp"),
    ] {
        if let Some(v) = json_to_text(raw.get(field)) {
            if !is_nimble_health_ok(Some(&v)) {
                issues.push(format!("{label}: {v}"));
            }
        }
    }
    let mut peak_temp: Option<f64> = None;
    for ctrl in raw
        .get("ctrlrs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(t) = ctrl
            .as_object()
            .and_then(|c| max_sensor_temp(c.get("ctrlr_sensors")))
        {
            peak_temp = Some(peak_temp.map_or(t, |p| p.max(t)));
        }
    }
    let is_unhealthy = !issues.is_empty();
    let status = if is_unhealthy {
        if issues.iter().any(|i| has_fail_or_crit(i)) {
            "failed".to_string()
        } else {
            "degraded".to_string()
        }
    } else {
        "online".to_string()
    };
    let status_detail = if !issues.is_empty() {
        Some(issues.join(", "))
    } else {
        chassis_type.clone()
    };
    Some(NimbleShelf {
        name,
        array_name,
        status,
        status_detail,
        model: json_to_text(raw.get("model_ext")).or_else(|| json_to_text(raw.get("model"))),
        position: chassis_type,
        temperature_celsius: peak_temp,
        is_unhealthy,
    })
}

pub(super) fn parse_link_speed(val: Option<&Value>) -> Option<f64> {
    if let Some(n) = json_to_f64(val).filter(|v| *v > 0.0) {
        return Some(if n >= 1000.0 {
            (n * MBPS_TO_BYTES_PER_SEC).round()
        } else {
            (n * GBPS_TO_BYTES_PER_SEC).round()
        });
    }
    let text = json_to_text(val)?;
    let lower = text.to_ascii_lowercase();
    let mut digits = String::new();
    let mut rest = "";
    for (idx, ch) in lower.char_indices() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else if !digits.is_empty() {
            rest = lower[idx..].trim_start();
            break;
        }
    }
    let num: f64 = digits.parse().ok()?;
    if rest.starts_with('m') {
        Some((num * MBPS_TO_BYTES_PER_SEC).round())
    } else if rest.starts_with('g') {
        Some((num * GBPS_TO_BYTES_PER_SEC).round())
    } else {
        None
    }
}

pub(super) fn read_network_interface(raw: &JsonObj, multi_array: bool) -> Option<NimblePort> {
    let nic_name = json_to_text(raw.get("name"))?;
    let present = json_to_bool(raw.get("is_present")).or_else(|| json_to_bool(raw.get("present")));
    if present == Some(false) {
        return None;
    }
    let array_name = json_to_text(raw.get("array_name"));
    let ctrl_name = json_to_text(raw.get("controller_name"));
    let base_name = match ctrl_name {
        Some(c) => format!("{c}:{nic_name}"),
        None => nic_name,
    };
    let name = match (&array_name, multi_array) {
        (Some(an), true) => format!("{an} / {base_name}"),
        _ => base_name,
    };
    let has_ip = raw
        .get("ip_list")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let nic_type = json_to_text(raw.get("nic_type"));
    let in_use = has_ip
        || nic_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("mgmt"));
    let raw_link = json_to_text(raw.get("link_status"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let is_up = matches!(raw_link.as_str(), "link_status_up" | "up" | "online");
    let is_down = matches!(raw_link.as_str(), "link_status_down" | "down" | "offline");
    let status = if is_up {
        "up"
    } else if is_down {
        if in_use {
            "down"
        } else {
            "unused"
        }
    } else if in_use {
        "unknown"
    } else {
        "unused"
    };
    Some(NimblePort {
        name,
        array_name,
        status: status.to_string(),
        protocol: "Ethernet",
        port_type: nic_type,
        in_use,
        speed_bytes_per_sec: parse_link_speed(
            raw.get("link_speed").or_else(|| raw.get("max_link_speed")),
        ),
        is_offline: in_use && is_down,
    })
}

pub(super) fn read_fc_port(raw: &JsonObj, multi_array: bool) -> Option<NimblePort> {
    let port_name = json_to_text(raw.get("name")).or_else(|| json_to_text(raw.get("id")))?;
    let array_name = json_to_text(raw.get("array_name"));
    let ctrl_name = json_to_text(raw.get("controller_name"));
    let base_name = match ctrl_name {
        Some(c) => format!("{c}:{port_name}"),
        None => port_name,
    };
    let name = match (&array_name, multi_array) {
        (Some(an), true) => format!("{an} / {base_name}"),
        _ => base_name,
    };
    let link_info = raw.get("link_info").and_then(Value::as_object);
    let op = link_info
        .and_then(|l| json_to_text(l.get("operational_status")))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let online = json_to_bool(raw.get("online"));
    let is_up = op.contains("operational") && !op.contains("non");
    let is_down = op.contains("link_down")
        || op.contains("offline")
        || op.contains("down")
        || op.contains("fault");
    let in_use = online == Some(true) || is_up;
    let status = if is_up {
        "up"
    } else if online == Some(false) {
        "unused"
    } else if is_down {
        "down"
    } else {
        "unknown"
    };
    Some(NimblePort {
        name,
        array_name,
        status: status.to_string(),
        protocol: "FC",
        port_type: Some("Target".to_string()),
        in_use,
        speed_bytes_per_sec: link_info.and_then(|l| {
            parse_link_speed(l.get("link_speed").or_else(|| l.get("max_link_speed")))
        }),
        is_offline: in_use && is_down,
    })
}

pub(super) fn read_partner(raw: &JsonObj) -> Option<NimblePartner> {
    let name = json_to_text(raw.get("name"))?;
    let is_alive = json_to_bool(raw.get("is_alive"));
    let paused = json_to_bool(raw.get("paused")) == Some(true);
    let err_detail = json_to_text(raw.get("last_sync_error"))
        .or_else(|| json_to_text(raw.get("last_keepalive_error")));
    let (status, is_unhealthy) = if is_alive == Some(false) {
        ("unreachable", true)
    } else if paused {
        ("paused", true)
    } else if err_detail.is_some() {
        ("sync_error", true)
    } else {
        ("reachable", false)
    };
    Some(NimblePartner {
        name,
        target: json_to_text(raw.get("hostname"))
            .or_else(|| json_to_text(raw.get("repl_hostname"))),
        partner_type: json_to_text(raw.get("partner_type")),
        status,
        status_detail: err_detail,
        paused,
        is_unhealthy,
    })
}

pub(super) fn read_alarm(raw: &JsonObj) -> Option<NimbleAlarm> {
    let status = json_to_text(raw.get("status"))
        .unwrap_or_else(|| "open".to_string())
        .to_ascii_lowercase();
    if status != "open" {
        return None;
    }
    if json_to_f64(raw.get("ack_time")).is_some_and(|t| t > 0.0) {
        return None;
    }
    let sev = json_to_text(raw.get("severity"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let severity = match sev.as_str() {
        "critical" | "fatal" => "critical",
        "warning" | "minor" => "warning",
        _ => return None,
    };
    let id = json_to_text(raw.get("id"))
        .or_else(|| json_to_text(raw.get("curr_onset_event_id")))
        .unwrap_or_else(|| "unknown".to_string());
    let category = json_to_text(raw.get("category"));
    let object_name =
        json_to_text(raw.get("object_name")).or_else(|| json_to_text(raw.get("array")));
    let desc: String = json_to_text(raw.get("activity"))
        .or_else(|| json_to_text(raw.get("description")))
        .unwrap_or_else(|| match &category {
            Some(c) => format!("Nimble {c} alarm"),
            None => "Nimble alarm".to_string(),
        })
        .chars()
        .take(240)
        .collect();
    Some(NimbleAlarm {
        id,
        severity,
        category,
        object_name,
        description: desc,
    })
}
