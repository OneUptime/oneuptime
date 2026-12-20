//! Dell PowerMax JSON readers and OTLP metric builder.

use super::*;

#[derive(Debug, Clone)]
pub(super) struct PowerMaxCapacity {
    pub(super) usable_bytes: Option<f64>,
    pub(super) used_bytes: Option<f64>,
    pub(super) subscribed_bytes: Option<f64>,
    pub(super) data_reduction_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct PowerMaxStorageGroup {
    pub(super) id: String,
    pub(super) sg_type: Option<String>,
    pub(super) srp: Option<String>,
    pub(super) service_level: Option<String>,
    pub(super) volume_count: Option<f64>,
    pub(super) capacity_bytes: Option<f64>,
    pub(super) used_bytes: Option<f64>,
    pub(super) data_reduction_ratio: Option<f64>,
    pub(super) is_realtime: bool,
    pub(super) srdf_states: Vec<String>,
    pub(super) srdf_modes: Vec<String>,
    pub(super) srdf_groups: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) struct PowerMaxVolume {
    pub(super) id: String,
    pub(super) identifier: Option<String>,
    pub(super) status: Option<String>,
    pub(super) emulation: Option<String>,
    pub(super) capacity_bytes: Option<f64>,
    pub(super) used_bytes: Option<f64>,
    pub(super) storage_group: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct PowerMaxSrp {
    pub(super) id: String,
    pub(super) emulation: Option<String>,
    pub(super) usable_bytes: Option<f64>,
    pub(super) used_bytes: Option<f64>,
    pub(super) subscribed_bytes: Option<f64>,
    pub(super) data_reduction_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct PowerMaxDirector {
    pub(super) id: String,
    pub(super) role: &'static str,
    pub(super) dir_type: String,
    pub(super) status: Option<String>,
    pub(super) is_online: bool,
    pub(super) engine: Option<f64>,
    pub(super) slot: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct PowerMaxPort {
    pub(super) id: String,
    pub(super) director: String,
    pub(super) port: String,
    pub(super) protocol: String,
    pub(super) port_type: Option<String>,
    pub(super) status: Option<String>,
    pub(super) is_online: bool,
    pub(super) is_in_use: bool,
    pub(super) speed_gbps: Option<f64>,
    pub(super) rx_power_mw: Option<f64>,
    pub(super) tx_power_mw: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct PowerMaxSrdfGroup {
    pub(super) id: String,
    pub(super) label: Option<String>,
    pub(super) modes: Vec<String>,
    pub(super) states: Vec<String>,
    pub(super) is_offline: bool,
    pub(super) remote_symmetrix_id: Option<String>,
    pub(super) remote_group: Option<String>,
    pub(super) lag_seconds: Option<f64>,
    pub(super) volume_count: Option<f64>,
    pub(super) capacity_bytes: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct PowerMaxAlert {
    pub(super) id: String,
    pub(super) severity: &'static str,
    pub(super) alert_type: Option<String>,
    pub(super) object: Option<String>,
    pub(super) object_type: Option<String>,
    pub(super) description: String,
    pub(super) created_ms: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct PowerMaxRegistration {
    pub(super) diagnostic: Option<bool>,
    pub(super) realtime: Option<bool>,
    pub(super) realtime_storage_groups: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) struct PowerMaxArrayReading {
    pub(super) symmetrix_id: String,
    pub(super) model: Option<String>,
    pub(super) microcode: Option<String>,
    pub(super) capacity: Option<PowerMaxCapacity>,
    pub(super) health_scores: Vec<(String, f64)>,
    pub(super) registration: PowerMaxRegistration,
    pub(super) performance: HashMap<String, Vec<UnispherePerfInstance>>,
    pub(super) storage_groups: Option<Vec<PowerMaxStorageGroup>>,
    pub(super) volumes: Option<Vec<PowerMaxVolume>>,
    pub(super) srps: Option<Vec<PowerMaxSrp>>,
    pub(super) directors: Option<Vec<PowerMaxDirector>>,
    pub(super) ports: Option<Vec<PowerMaxPort>>,
    pub(super) srdf_groups: Option<Vec<PowerMaxSrdfGroup>>,
    pub(super) alerts: Option<Vec<PowerMaxAlert>>,
    pub(super) realtime_storage_groups: BTreeMap<String, Vec<UnisphereTimedPoint>>,
    pub(super) volume_performance: BTreeMap<String, UnisphereTimedPoint>,
    pub(super) totals: BTreeMap<String, usize>,
    pub(super) warnings: Vec<String>,
}

fn scaled(val: Option<&Value>, unit: f64) -> Option<f64> {
    json_to_f64(val).filter(|n| *n >= 0.0).map(|n| n * unit)
}

fn id_of(val: Option<&Value>) -> Option<String> {
    let v = val?;
    v.as_object()
        .and_then(|o| json_to_text(o.get("id")))
        .or_else(|| json_to_text(Some(v)))
}

fn unique_strings(values: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for v in values {
        if seen.insert(v.clone()) {
            out.push(v);
        }
    }
    out
}

fn normalize_srdf_state(state: &str) -> String {
    state
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_broken_srdf_state(state: &str) -> bool {
    matches!(
        normalize_srdf_state(state).as_str(),
        "suspended"
            | "partitioned"
            | "failedover"
            | "split"
            | "transidle"
            | "invalid"
            | "r1updated"
            | "r1updinprog"
    )
}

fn is_healthy_srdf_state(state: &str) -> bool {
    matches!(
        normalize_srdf_state(state).as_str(),
        "synchronized" | "consistent" | "activeactive" | "activebias" | "syncinprog"
    )
}

fn worst_srdf_state(states: &[String]) -> Option<String> {
    states
        .iter()
        .find(|s| is_broken_srdf_state(s))
        .or_else(|| states.iter().find(|s| is_healthy_srdf_state(s)))
        .or_else(|| states.first())
        .cloned()
}

fn srdf_group_problem(group: &PowerMaxSrdfGroup) -> Option<String> {
    if group.is_offline {
        return Some("Offline".to_string());
    }
    group
        .states
        .iter()
        .find(|s| is_broken_srdf_state(s))
        .cloned()
}

pub(super) fn read_capacity(
    provisioning: Option<&JsonObj>,
    srps: Option<&[PowerMaxSrp]>,
) -> Option<PowerMaxCapacity> {
    let system = provisioning
        .and_then(|p| p.get("system_capacity"))
        .and_then(Value::as_object);
    let efficiency = provisioning
        .and_then(|p| p.get("system_efficiency"))
        .and_then(Value::as_object);

    let mut usable_bytes = system.and_then(|s| scaled(s.get("usable_total_tb"), TB));
    let mut used_bytes = system.and_then(|s| scaled(s.get("usable_used_tb"), TB));
    let mut subscribed_bytes = system.and_then(|s| scaled(s.get("subscribed_total_tb"), TB));

    if usable_bytes.is_none() {
        if let Some(list) = srps.filter(|l| !l.is_empty()) {
            let mut u = 0.0;
            let mut us = 0.0;
            let mut sub = 0.0;
            let mut seen = false;
            for srp in list {
                if let Some(sb) = srp.usable_bytes {
                    u += sb;
                    us += srp.used_bytes.unwrap_or(0.0);
                    sub += srp.subscribed_bytes.unwrap_or(0.0);
                    seen = true;
                }
            }
            if seen {
                usable_bytes = Some(u);
                used_bytes = Some(us);
                subscribed_bytes = Some(sub);
            }
        }
    }

    let data_reduction_ratio = efficiency
        .and_then(|e| json_to_f64(e.get("data_reduction_ratio_to_one")))
        .filter(|r| *r > 0.0);

    if usable_bytes.is_none()
        && used_bytes.is_none()
        && subscribed_bytes.is_none()
        && data_reduction_ratio.is_none()
    {
        return None;
    }

    Some(PowerMaxCapacity {
        usable_bytes,
        used_bytes,
        subscribed_bytes,
        data_reduction_ratio,
    })
}

pub(super) fn read_health_scores(health: Option<&JsonObj>) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    for entry in health
        .and_then(|h| h.get("health_score_metric"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if obj.get("expired").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if let (Some(metric), Some(score)) = (
            json_to_text(obj.get("metric")),
            json_to_f64(obj.get("health_score")),
        ) {
            out.push((metric.to_ascii_lowercase(), score));
        }
    }
    out
}

pub(super) fn read_registration(details: Option<&JsonObj>) -> PowerMaxRegistration {
    let Some(obj) = details else {
        return PowerMaxRegistration::default();
    };
    let groups = match obj.get("selectedSGs") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| json_to_text(Some(v)))
            .collect::<Vec<_>>(),
        other => json_to_text(other)
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect(),
    };
    PowerMaxRegistration {
        diagnostic: obj.get("diagnostic").and_then(Value::as_bool),
        realtime: obj.get("realtime").and_then(Value::as_bool),
        realtime_storage_groups: unique_strings(groups),
    }
}

pub(super) fn read_srp(obj: &JsonObj) -> Option<PowerMaxSrp> {
    let id = json_to_text(obj.get("srpId"))?;
    let cap = obj.get("srp_capacity").and_then(Value::as_object);
    let eff = obj.get("srp_efficiency").and_then(Value::as_object);
    let ratio = eff
        .and_then(|e| json_to_f64(e.get("data_reduction_ratio_to_one")))
        .filter(|r| *r > 0.0);
    Some(PowerMaxSrp {
        id,
        emulation: json_to_text(obj.get("emulation")),
        usable_bytes: cap.and_then(|c| scaled(c.get("usable_total_tb"), TB)),
        used_bytes: cap.and_then(|c| scaled(c.get("usable_used_tb"), TB)),
        subscribed_bytes: cap.and_then(|c| scaled(c.get("subscribed_total_tb"), TB)),
        data_reduction_ratio: ratio,
    })
}

pub(super) fn read_storage_group(
    obj: &JsonObj,
    rt_groups: &HashSet<String>,
) -> Option<PowerMaxStorageGroup> {
    let id = json_to_text(obj.get("id"))?;
    let mut states = Vec::new();
    let mut modes = Vec::new();
    let mut groups = Vec::new();
    for info in obj
        .get("rdf_infos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(m) = info.as_object() else {
            continue;
        };
        states.extend(UnisphereClient::text_list(m.get("states")));
        modes.extend(UnisphereClient::text_list(m.get("modes")));
        if let Some(local) = id_of(m.get("local_rdf_group")) {
            groups.push(local);
        }
    }
    let ratio = json_to_f64(obj.get("data_reduction_ratio_to_one")).filter(|r| *r > 0.0);
    let is_realtime = rt_groups.contains(&id);
    Some(PowerMaxStorageGroup {
        id,
        sg_type: json_to_text(obj.get("type")),
        srp: id_of(obj.get("srp")),
        service_level: id_of(obj.get("service_level")),
        volume_count: json_to_f64(obj.get("num_of_volumes")),
        capacity_bytes: scaled(obj.get("cap_gb"), GB),
        used_bytes: scaled(obj.get("effective_used_capacity_gb"), GB),
        data_reduction_ratio: ratio,
        is_realtime,
        srdf_states: unique_strings(states),
        srdf_modes: unique_strings(modes),
        srdf_groups: unique_strings(groups),
    })
}

pub(super) fn read_volume(obj: &JsonObj) -> Option<PowerMaxVolume> {
    let id = json_to_text(obj.get("id"))?;
    let first_group = obj
        .get("storage_groups")
        .and_then(Value::as_array)
        .and_then(|a| id_of(a.first()));
    Some(PowerMaxVolume {
        id,
        identifier: json_to_text(obj.get("identifier")),
        status: json_to_text(obj.get("status")),
        emulation: json_to_text(obj.get("emulation")),
        capacity_bytes: scaled(obj.get("cap_gb"), GB),
        used_bytes: scaled(obj.get("effective_used_capacity_gb"), GB),
        storage_group: first_group,
    })
}

fn director_role(dir_id: &str) -> (&'static str, &'static str) {
    let prefix = dir_id.split('-').next().unwrap_or("").to_ascii_uppercase();
    match prefix.as_str() {
        "FA" | "FN" | "SE" | "EF" | "OR" | "OS" => ("frontend", "Front end"),
        "DF" | "DN" | "DX" | "DA" => ("backend", "Back end"),
        "RF" | "RE" => ("srdf", "SRDF"),
        _ => ("infrastructure", "Infrastructure"),
    }
}

pub(super) fn read_director(obj: &JsonObj) -> Option<PowerMaxDirector> {
    let id = json_to_text(obj.get("id")).or_else(|| json_to_text(obj.get("directorId")))?;
    let status = json_to_text(obj.get("status")).or_else(|| json_to_text(obj.get("availability")));
    let (role, role_words) = director_role(&id);
    let is_online = status
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("online"));
    Some(PowerMaxDirector {
        id,
        role,
        dir_type: json_to_text(obj.get("type")).unwrap_or_else(|| role_words.to_string()),
        status,
        is_online,
        engine: json_to_f64(obj.get("engine_number")),
        slot: json_to_f64(obj.get("slot_number"))
            .or_else(|| json_to_f64(obj.get("director_slot_number"))),
    })
}

fn port_protocol(obj: &JsonObj) -> String {
    let proto = json_to_text(obj.get("protocol"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    let ptype = json_to_text(obj.get("type"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    if obj.get("nvmetcp_endpoint").and_then(Value::as_bool) == Some(true) {
        return "NVMe/TCP".to_string();
    }
    if proto.contains("rdf") || ptype == "rdf" {
        return if proto.contains("gige") || proto.contains("ip") {
            "SRDF over IP".to_string()
        } else {
            "SRDF over FC".to_string()
        };
    }
    if obj.get("iscsi_endpoint").and_then(Value::as_bool) == Some(true) || proto.contains("iscsi") {
        return "iSCSI".to_string();
    }
    if proto.contains("nvme") {
        return "NVMe over FC".to_string();
    }
    if proto.contains("ficon") {
        return "FICON".to_string();
    }
    if proto.contains("fc") {
        return "Fibre Channel".to_string();
    }
    if proto.contains("gige") {
        return "Ethernet".to_string();
    }
    json_to_text(obj.get("protocol"))
        .or_else(|| json_to_text(obj.get("type")))
        .unwrap_or_else(|| "Port".to_string())
}

pub(super) fn read_port(obj: &JsonObj, srdf_port_ids: &HashSet<String>) -> Option<PowerMaxPort> {
    let director = id_of(obj.get("director"))?;
    let port = json_to_text(obj.get("port_number"))?;
    let id = format!("{director}:{port}");
    let status = json_to_text(obj.get("port_status"));
    let is_online = status
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("on") || s.eq_ignore_ascii_case("online"));
    let port_groups = json_to_f64(obj.get("num_of_port_groups")).unwrap_or(0.0);
    let masking_views = json_to_f64(obj.get("num_of_masking_views")).unwrap_or(0.0);
    let is_in_use = port_groups > 0.0 || masking_views > 0.0 || srdf_port_ids.contains(&id);
    Some(PowerMaxPort {
        id,
        director,
        port,
        protocol: port_protocol(obj),
        port_type: json_to_text(obj.get("type")),
        status,
        is_online,
        is_in_use,
        speed_gbps: json_to_f64(obj.get("negotiated_speed"))
            .or_else(|| json_to_f64(obj.get("max_speed"))),
        rx_power_mw: json_to_f64(obj.get("rx_power_level_mw")),
        tx_power_mw: json_to_f64(obj.get("tx_power_level_mw")),
    })
}

pub(super) fn srdf_group_port_ids(obj: &JsonObj) -> Vec<String> {
    let mut ids = Vec::new();
    for entry in obj
        .get("ports")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(p) = entry.as_object() else {
            continue;
        };
        if let (Some(dir), Some(num)) =
            (id_of(p.get("director")), json_to_text(p.get("port_number")))
        {
            ids.push(format!("{dir}:{num}"));
        }
    }
    ids
}

pub(super) fn read_srdf_group(
    obj: &JsonObj,
    states_by_group: &HashMap<String, Vec<String>>,
) -> Option<PowerMaxSrdfGroup> {
    let id = json_to_text(obj.get("id"))?;
    let remote = obj.get("remote_rdf_group").and_then(Value::as_object);
    let rdfa = obj.get("rdfa_properties").and_then(Value::as_object);
    let is_async = obj.get("async").and_then(Value::as_bool) == Some(true);
    let states = states_by_group.get(&id).cloned().unwrap_or_default();
    Some(PowerMaxSrdfGroup {
        id,
        label: json_to_text(obj.get("label")),
        modes: UnisphereClient::text_list(obj.get("modes")),
        states,
        is_offline: obj.get("offline").and_then(Value::as_bool) == Some(true),
        remote_symmetrix_id: remote.and_then(|r| id_of(r.get("system"))),
        remote_group: remote.and_then(|r| json_to_text(r.get("id"))),
        lag_seconds: if is_async {
            rdfa.and_then(|r| json_to_f64(r.get("r1_to_r2_lag_time")))
        } else {
            None
        },
        volume_count: json_to_f64(obj.get("num_of_volumes")),
        capacity_bytes: scaled(obj.get("cap_gb"), GB),
    })
}

pub(super) fn derive_srdf_groups_from_sgs(sgs: &[PowerMaxStorageGroup]) -> Vec<PowerMaxSrdfGroup> {
    let mut by_id: BTreeMap<String, PowerMaxSrdfGroup> = BTreeMap::new();
    for sg in sgs {
        for gid in &sg.srdf_groups {
            let entry = by_id
                .entry(gid.clone())
                .or_insert_with(|| PowerMaxSrdfGroup {
                    id: gid.clone(),
                    label: None,
                    modes: Vec::new(),
                    states: Vec::new(),
                    is_offline: false,
                    remote_symmetrix_id: None,
                    remote_group: None,
                    lag_seconds: None,
                    volume_count: None,
                    capacity_bytes: None,
                });
            let mut s = entry.states.clone();
            s.extend(sg.srdf_states.iter().cloned());
            entry.states = unique_strings(s);
            let mut m = entry.modes.clone();
            m.extend(sg.srdf_modes.iter().cloned());
            entry.modes = unique_strings(m);
        }
    }
    by_id.into_values().collect()
}

pub(super) fn read_alert(obj: &JsonObj) -> Option<PowerMaxAlert> {
    let id = json_to_text(obj.get("alertId"))?;
    if obj.get("acknowledged").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let state = json_to_text(obj.get("state"))
        .unwrap_or_default()
        .to_ascii_uppercase();
    if state == "CLEARED" || state == "ACKNOWLEDGED" {
        return None;
    }
    let sev = json_to_text(obj.get("severity"))
        .unwrap_or_default()
        .to_ascii_uppercase();
    let severity = match sev.as_str() {
        "FATAL" | "CRITICAL" => "critical",
        "WARNING" | "MINOR" => "warning",
        _ => return None,
    };
    let desc: String = json_to_text(obj.get("description"))
        .unwrap_or_else(|| "Unisphere alert".to_string())
        .chars()
        .take(500)
        .collect();
    Some(PowerMaxAlert {
        id,
        severity,
        alert_type: json_to_text(obj.get("type")),
        object: json_to_text(obj.get("object")),
        object_type: json_to_text(obj.get("object_type")),
        description: desc,
        created_ms: json_to_f64(obj.get("created_date_milliseconds")).map(|v| v as i64),
    })
}

pub(super) fn read_port_instance_id(id: &str) -> Option<String> {
    let (dir, port_str) = id.split_once(':')?;
    let mut parts = dir.split('-');
    let prefix = parts.next()?;
    let rest = parts.next()?;
    if parts.next().is_some()
        || prefix.len() != 2
        || !prefix.bytes().all(|b| b.is_ascii_alphabetic())
        || rest.is_empty()
        || !rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return None;
    }
    let port_num = port_str.parse::<u64>().ok()?;
    Some(format!("{dir}:{port_num}"))
}

// ---------------- OTLP Builder ----------------

fn usec(val: Option<f64>) -> Option<f64> {
    val.filter(|v| *v >= 0.0).map(|v| v * USEC_PER_MS)
}

fn bytes_per_sec(val: Option<f64>) -> Option<f64> {
    val.filter(|v| *v >= 0.0).map(|v| v * MB)
}

fn overall_response_time_ms(m: &HashMap<String, f64>) -> Option<f64> {
    if let Some(&rt) = m.get("ResponseTime") {
        return Some(rt);
    }
    let read = *m.get("ReadResponseTime")?;
    let write = *m.get("WriteResponseTime")?;
    let reads = *m.get("HostReads")?;
    let writes = *m.get("HostWrites")?;
    if reads < 0.0 || writes < 0.0 || reads + writes <= 0.0 {
        return None;
    }
    Some((read * reads + write * writes) / (reads + writes))
}

pub(super) fn build_powermax_otlp(
    reading: &PowerMaxArrayReading,
    unisphere_version: &str,
    time_ms: i64,
) -> StorageArrayOtlpResource {
    let mut res =
        StorageArrayOtlpResource::new(&[(SYMMETRIX_ID_ATTR, &reading.symmetrix_id)], time_ms);
    append_array_and_alert_metrics(&mut res, reading, unisphere_version);
    append_storage_group_metrics(&mut res, reading);
    append_volume_and_srp_metrics(&mut res, reading);
    append_director_and_port_metrics(&mut res, reading);
    append_srdf_metrics(&mut res, reading);
    res
}

fn append_array_and_alert_metrics(
    res: &mut StorageArrayOtlpResource,
    reading: &PowerMaxArrayReading,
    unisphere_version: &str,
) {
    // Array info
    res.gauge(
        "powermax_array_info",
        Some(1.0),
        &[
            ("symmetrix_id", &reading.symmetrix_id),
            ("model", reading.model.as_deref().unwrap_or("")),
            ("microcode", reading.microcode.as_deref().unwrap_or("")),
            ("unisphere_version", unisphere_version),
        ],
        None,
    );

    if let Some(cap) = &reading.capacity {
        res.gauge(
            "powermax_array_capacity_usable_bytes",
            cap.usable_bytes,
            &[],
            None,
        );
        res.gauge(
            "powermax_array_capacity_used_bytes",
            cap.used_bytes,
            &[],
            None,
        );
        if let (Some(u), Some(used)) = (cap.usable_bytes.filter(|v| *v > 0.0), cap.used_bytes) {
            res.gauge(
                "powermax_array_capacity_used_percent",
                Some(((used / u) * 100.0).min(100.0)),
                &[],
                None,
            );
        }
        res.gauge(
            "powermax_array_capacity_subscribed_bytes",
            cap.subscribed_bytes,
            &[],
            None,
        );
        res.gauge(
            "powermax_array_data_reduction_ratio",
            cap.data_reduction_ratio,
            &[],
            None,
        );
    }

    for (metric, score) in &reading.health_scores {
        res.gauge(
            "powermax_array_health_score",
            Some(*score),
            &[("health_metric", metric)],
            None,
        );
    }

    if let Some(diag) = reading.registration.diagnostic {
        let rt_str = if reading.registration.realtime == Some(true) {
            "true"
        } else {
            "false"
        };
        res.gauge(
            "powermax_array_performance_collection",
            Some(if diag { 1.0 } else { 0.0 }),
            &[("realtime", rt_str)],
            None,
        );
    }

    if let Some(array_inst) = reading.performance.get("Array").and_then(|list| {
        list.iter()
            .find(|i| i.id == reading.symmetrix_id)
            .or_else(|| list.first())
    }) {
        let at = array_inst.timestamp_ms;
        let m = &array_inst.metrics;
        let iops = m.get("HostIOs").copied();
        let mbs = m.get("HostMBs").copied();
        let read_share = m.get("PercentReads").map(|p| p / 100.0);
        let write_share = m
            .get("PercentWrites")
            .map(|p| p / 100.0)
            .or_else(|| read_share.map(|r| 1.0 - r));

        res.gauge("powermax_array_iops", iops, &[], at);
        res.gauge(
            "powermax_array_throughput_bytes",
            bytes_per_sec(mbs),
            &[],
            at,
        );
        if let (Some(rs), Some(io)) = (read_share, iops) {
            res.gauge("powermax_array_read_iops", Some(io * rs), &[], at);
        }
        if let (Some(ws), Some(io)) = (write_share, iops) {
            res.gauge("powermax_array_write_iops", Some(io * ws), &[], at);
        }
        if let (Some(rs), Some(mb)) = (read_share, mbs) {
            res.gauge(
                "powermax_array_read_throughput_bytes",
                Some(mb * rs * MB),
                &[],
                at,
            );
        }
        if let (Some(ws), Some(mb)) = (write_share, mbs) {
            res.gauge(
                "powermax_array_write_throughput_bytes",
                Some(mb * ws * MB),
                &[],
                at,
            );
        }
        res.gauge(
            "powermax_array_response_time_usec",
            usec(m.get("ReadResponseTime").copied()),
            &[("operation", "read")],
            at,
        );
        res.gauge(
            "powermax_array_response_time_usec",
            usec(m.get("WriteResponseTime").copied()),
            &[("operation", "write")],
            at,
        );
        res.gauge(
            "powermax_array_cache_hit_percent",
            m.get("PercentHit").copied(),
            &[],
            at,
        );
        res.gauge(
            "powermax_array_write_pending_percent",
            m.get("PercentCacheWP").copied(),
            &[],
            at,
        );
        res.gauge(
            "powermax_array_frontend_busy_percent",
            m.get("FEUtilization").copied(),
            &[],
            at,
        );
        res.gauge(
            "powermax_array_backend_busy_percent",
            m.get("BEUtilization").copied(),
            &[],
            at,
        );
        res.gauge(
            "powermax_array_srdf_busy_percent",
            m.get("RDFUtilization").copied(),
            &[],
            at,
        );
    }

    // Alerts
    if let Some(alerts) = &reading.alerts {
        res.gauge(
            "powermax_inventory_listed",
            Some(alerts.len() as f64),
            &[("scrape_endpoint", EP_ARRAY)],
            None,
        );
        for alert in alerts {
            let created = alert
                .created_ms
                .and_then(DateTime::<Utc>::from_timestamp_millis)
                .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
                .unwrap_or_default();
            res.gauge(
                "powermax_alert_open",
                Some(1.0),
                &[
                    ("alert_id", &alert.id),
                    ("severity", alert.severity),
                    ("alert_type", alert.alert_type.as_deref().unwrap_or("")),
                    ("object", alert.object.as_deref().unwrap_or("")),
                    ("object_type", alert.object_type.as_deref().unwrap_or("")),
                    ("description", &alert.description),
                    ("created", &created),
                ],
                None,
            );
        }
    }
}

fn append_storage_group_metrics(
    res: &mut StorageArrayOtlpResource,
    reading: &PowerMaxArrayReading,
) {
    // Storage groups
    if let Some(groups) = &reading.storage_groups {
        if !reading.totals.contains_key(KIND_STORAGE_GROUP) {
            res.gauge(
                "powermax_inventory_listed",
                Some(groups.len() as f64),
                &[("scrape_endpoint", EP_STORAGE_GROUPS)],
                None,
            );
        }
        for g in groups {
            let state = worst_srdf_state(&g.srdf_states).unwrap_or_default();
            let modes = g.srdf_modes.join(", ");
            let rt_str = if g.is_realtime { "true" } else { "false" };
            res.gauge(
                "powermax_storage_group_info",
                Some(1.0),
                &[
                    ("storage_group", &g.id),
                    ("storage_group_type", g.sg_type.as_deref().unwrap_or("")),
                    ("srp", g.srp.as_deref().unwrap_or("")),
                    ("service_level", g.service_level.as_deref().unwrap_or("")),
                    ("realtime", rt_str),
                    ("state", &state),
                    ("mode", &modes),
                ],
                None,
            );
            let lbl = [("storage_group", g.id.as_str())];
            res.gauge(
                "powermax_storage_group_capacity_bytes",
                g.capacity_bytes,
                &lbl,
                None,
            );
            res.gauge(
                "powermax_storage_group_used_bytes",
                g.used_bytes,
                &lbl,
                None,
            );
            res.gauge("powermax_storage_group_volumes", g.volume_count, &lbl, None);
            res.gauge(
                "powermax_storage_group_data_reduction_ratio",
                g.data_reduction_ratio,
                &lbl,
                None,
            );
        }
    }
    for inst in reading
        .performance
        .get("StorageGroup")
        .into_iter()
        .flatten()
    {
        let lbl = [("storage_group", inst.id.as_str())];
        let at = inst.timestamp_ms;
        let m = &inst.metrics;
        res.gauge(
            "powermax_storage_group_response_time_usec",
            usec(m.get("ResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_read_response_time_usec",
            usec(m.get("ReadResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_write_response_time_usec",
            usec(m.get("WriteResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_iops",
            m.get("HostIOs").copied(),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_read_iops",
            m.get("HostReads").copied(),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_write_iops",
            m.get("HostWrites").copied(),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_throughput_bytes",
            bytes_per_sec(m.get("HostMBs").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_read_throughput_bytes",
            bytes_per_sec(m.get("HostMBReads").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_write_throughput_bytes",
            bytes_per_sec(m.get("HostMBWritten").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_cache_hit_percent",
            m.get("PercentHit").copied(),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_storage_group_host_io_limit_exceeded_percent",
            m.get("HostIOLimitPercentTimeExceeded").copied(),
            &lbl,
            at,
        );
    }
    for (sg_id, points) in &reading.realtime_storage_groups {
        let lbl = [("storage_group", sg_id.as_str())];
        for pt in points {
            let at = Some(pt.timestamp_ms);
            let m = &pt.metrics;
            res.gauge(
                "powermax_storage_group_realtime_response_time_usec",
                usec(overall_response_time_ms(m)),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_storage_group_realtime_read_response_time_usec",
                usec(m.get("ReadResponseTime").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_storage_group_realtime_write_response_time_usec",
                usec(m.get("WriteResponseTime").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_storage_group_realtime_iops",
                m.get("HostIOs").copied(),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_storage_group_realtime_throughput_bytes",
                bytes_per_sec(m.get("HostMBs").copied()),
                &lbl,
                at,
            );
        }
    }
}

fn append_volume_and_srp_metrics(
    res: &mut StorageArrayOtlpResource,
    reading: &PowerMaxArrayReading,
) {
    // Volumes
    if let Some(volumes) = &reading.volumes {
        if !reading.totals.contains_key(RESOURCE_KIND_VOLUME) {
            res.gauge(
                "powermax_inventory_listed",
                Some(volumes.len() as f64),
                &[("scrape_endpoint", EP_VOLUMES)],
                None,
            );
        }
        for v in volumes {
            let mut lbls = vec![("volume", v.id.as_str())];
            if let Some(ref name) = v.identifier {
                lbls.push(("volume_name", name.as_str()));
            }
            let mut info_lbls = lbls.clone();
            info_lbls.push(("storage_group", v.storage_group.as_deref().unwrap_or("")));
            info_lbls.push(("emulation", v.emulation.as_deref().unwrap_or("")));
            info_lbls.push(("status", v.status.as_deref().unwrap_or("")));
            res.gauge("powermax_volume_info", Some(1.0), &info_lbls, None);
            res.gauge(
                "powermax_volume_capacity_bytes",
                v.capacity_bytes,
                &lbls,
                None,
            );
            res.gauge("powermax_volume_used_bytes", v.used_bytes, &lbls, None);
        }
    }
    for (vol_id, pt) in &reading.volume_performance {
        let lbl = [("volume", vol_id.as_str())];
        let at = Some(pt.timestamp_ms);
        let m = &pt.metrics;
        res.gauge(
            "powermax_volume_response_time_usec",
            usec(m.get("ResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_volume_read_response_time_usec",
            usec(m.get("ReadResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_volume_write_response_time_usec",
            usec(m.get("WriteResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_volume_iops",
            m.get("IoRate")
                .copied()
                .or_else(|| m.get("HostIOs").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_volume_throughput_bytes",
            bytes_per_sec(m.get("HostMBs").copied()),
            &lbl,
            at,
        );
    }

    // SRPs
    if let Some(srps) = &reading.srps {
        res.gauge(
            "powermax_inventory_listed",
            Some(srps.len() as f64),
            &[("scrape_endpoint", EP_SRPS)],
            None,
        );
        for srp in srps {
            let lbl = [("srp", srp.id.as_str())];
            res.gauge(
                "powermax_srp_info",
                Some(1.0),
                &[
                    ("srp", &srp.id),
                    ("emulation", srp.emulation.as_deref().unwrap_or("")),
                ],
                None,
            );
            res.gauge(
                "powermax_srp_capacity_usable_bytes",
                srp.usable_bytes,
                &lbl,
                None,
            );
            res.gauge(
                "powermax_srp_capacity_used_bytes",
                srp.used_bytes,
                &lbl,
                None,
            );
            if let (Some(u), Some(used)) = (srp.usable_bytes.filter(|v| *v > 0.0), srp.used_bytes) {
                res.gauge(
                    "powermax_srp_capacity_used_percent",
                    Some(((used / u) * 100.0).min(100.0)),
                    &lbl,
                    None,
                );
            }
            res.gauge(
                "powermax_srp_capacity_subscribed_bytes",
                srp.subscribed_bytes,
                &lbl,
                None,
            );
            res.gauge(
                "powermax_srp_data_reduction_ratio",
                srp.data_reduction_ratio,
                &lbl,
                None,
            );
        }
    }
    for inst in reading.performance.get("SRP").into_iter().flatten() {
        let lbl = [("srp", inst.id.as_str())];
        let at = inst.timestamp_ms;
        let m = &inst.metrics;
        res.gauge(
            "powermax_srp_response_time_usec",
            usec(m.get("ResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge("powermax_srp_iops", m.get("HostIOs").copied(), &lbl, at);
        res.gauge(
            "powermax_srp_throughput_bytes",
            bytes_per_sec(m.get("HostMBs").copied()),
            &lbl,
            at,
        );
    }
}

fn append_director_and_port_metrics(
    res: &mut StorageArrayOtlpResource,
    reading: &PowerMaxArrayReading,
) {
    // Directors
    if let Some(directors) = &reading.directors {
        res.gauge(
            "powermax_inventory_listed",
            Some(directors.len() as f64),
            &[("scrape_endpoint", EP_DIRECTORS)],
            None,
        );
        for d in directors {
            let eng = d
                .engine
                .map(|v| format!("{}", v as i64))
                .unwrap_or_default();
            let slot = d.slot.map(|v| format!("{}", v as i64)).unwrap_or_default();
            res.gauge(
                "powermax_director_info",
                Some(1.0),
                &[
                    ("director", &d.id),
                    ("component", &d.id),
                    ("role", d.role),
                    ("director_type", &d.dir_type),
                    ("status", d.status.as_deref().unwrap_or("")),
                    ("engine", &eng),
                    ("slot", &slot),
                ],
                None,
            );
            if !d.is_online {
                res.gauge(
                    "powermax_director_offline",
                    Some(1.0),
                    &[
                        ("director", &d.id),
                        ("component", &d.id),
                        ("role", d.role),
                        ("status", d.status.as_deref().unwrap_or("unknown")),
                    ],
                    None,
                );
            }
        }
    }
    for cat in ["FEDirector", "BEDirector", "RDFDirector"] {
        for inst in reading.performance.get(cat).into_iter().flatten() {
            let lbl = [
                ("director", inst.id.as_str()),
                ("component", inst.id.as_str()),
            ];
            let at = inst.timestamp_ms;
            let m = &inst.metrics;
            res.gauge(
                "powermax_director_busy_percent",
                m.get("PercentBusy").copied(),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_director_iops",
                m.get("HostIOs").copied().or_else(|| m.get("IOs").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_director_throughput_bytes",
                bytes_per_sec(
                    m.get("HostMBs")
                        .copied()
                        .or_else(|| m.get("MBs").copied())
                        .or_else(|| m.get("MBSentAndReceived").copied()),
                ),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_director_read_response_time_usec",
                usec(m.get("ReadResponseTime").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_director_write_response_time_usec",
                usec(m.get("WriteResponseTime").copied()),
                &lbl,
                at,
            );
        }
    }

    // Ports
    if let Some(ports) = &reading.ports {
        res.gauge(
            "powermax_inventory_listed",
            Some(ports.len() as f64),
            &[("scrape_endpoint", EP_PORTS)],
            None,
        );
        for p in ports {
            let lbl = [
                ("port_id", p.id.as_str()),
                ("component", p.id.as_str()),
                ("director", p.director.as_str()),
                ("port", p.port.as_str()),
            ];
            let in_use = if p.is_in_use { "true" } else { "false" };
            res.gauge(
                "powermax_port_info",
                Some(1.0),
                &[
                    ("port_id", &p.id),
                    ("component", &p.id),
                    ("director", &p.director),
                    ("port", &p.port),
                    ("protocol", &p.protocol),
                    ("port_type", p.port_type.as_deref().unwrap_or("")),
                    ("status", p.status.as_deref().unwrap_or("")),
                    ("in_use", in_use),
                ],
                None,
            );
            if p.is_in_use && !p.is_online {
                res.gauge(
                    "powermax_port_offline",
                    Some(1.0),
                    &[
                        ("port_id", &p.id),
                        ("component", &p.id),
                        ("director", &p.director),
                        ("port", &p.port),
                        ("protocol", &p.protocol),
                        ("status", p.status.as_deref().unwrap_or("unknown")),
                    ],
                    None,
                );
            }
            if let Some(gbps) = p.speed_gbps.filter(|v| *v > 0.0) {
                res.gauge(
                    "powermax_port_speed_bytes",
                    Some((gbps * 1_000_000_000.0) / 8.0),
                    &lbl,
                    None,
                );
            }
            res.gauge(
                "powermax_port_rx_power_milliwatts",
                p.rx_power_mw,
                &lbl,
                None,
            );
            res.gauge(
                "powermax_port_tx_power_milliwatts",
                p.tx_power_mw,
                &lbl,
                None,
            );
        }
    }
    let mut port_perf: BTreeMap<String, &UnispherePerfInstance> = BTreeMap::new();
    for cat in ["FEPort", "BEPort", "RDFPort"] {
        for inst in reading.performance.get(cat).into_iter().flatten() {
            if let Some(pid) = read_port_instance_id(&inst.id) {
                port_perf.insert(pid, inst);
            }
        }
    }
    for (pid, inst) in port_perf {
        if let Some((dir, num)) = pid.split_once(':') {
            let lbl = [
                ("port_id", pid.as_str()),
                ("component", pid.as_str()),
                ("director", dir),
                ("port", num),
            ];
            let at = inst.timestamp_ms;
            let m = &inst.metrics;
            res.gauge(
                "powermax_port_busy_percent",
                m.get("PercentBusy").copied(),
                &lbl,
                at,
            );
            res.gauge("powermax_port_iops", m.get("IOs").copied(), &lbl, at);
            res.gauge(
                "powermax_port_read_throughput_bytes",
                bytes_per_sec(m.get("MBRead").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_port_write_throughput_bytes",
                bytes_per_sec(m.get("MBWritten").copied()),
                &lbl,
                at,
            );
            res.gauge(
                "powermax_port_response_time_usec",
                usec(m.get("ResponseTime").copied()),
                &lbl,
                at,
            );
        }
    }
}

fn append_srdf_metrics(res: &mut StorageArrayOtlpResource, reading: &PowerMaxArrayReading) {
    // SRDF groups
    if let Some(groups) = &reading.srdf_groups {
        res.gauge(
            "powermax_inventory_listed",
            Some(groups.len() as f64),
            &[("scrape_endpoint", EP_SRDF_GROUPS)],
            None,
        );
        for g in groups {
            let mut lbl = vec![("srdf_group", g.id.as_str())];
            if let Some(ref l) = g.label {
                lbl.push(("srdf_label", l.as_str()));
            }
            let problem = srdf_group_problem(g);
            let state = problem
                .clone()
                .or_else(|| worst_srdf_state(&g.states))
                .unwrap_or_default();
            let modes = g.modes.join(", ");
            let mut info_lbl = lbl.clone();
            info_lbl.push((
                "remote_symmetrix_id",
                g.remote_symmetrix_id.as_deref().unwrap_or(""),
            ));
            info_lbl.push(("remote_srdf_group", g.remote_group.as_deref().unwrap_or("")));
            info_lbl.push(("mode", &modes));
            info_lbl.push(("state", &state));
            res.gauge("powermax_srdf_group_info", Some(1.0), &info_lbl, None);
            if let Some(ref prob) = problem {
                let mut nh_lbl = lbl.clone();
                nh_lbl.push(("state", prob.as_str()));
                nh_lbl.push((
                    "remote_symmetrix_id",
                    g.remote_symmetrix_id.as_deref().unwrap_or(""),
                ));
                res.gauge("powermax_srdf_group_not_healthy", Some(1.0), &nh_lbl, None);
            }
            res.gauge("powermax_srdf_group_lag_seconds", g.lag_seconds, &lbl, None);
            res.gauge("powermax_srdf_group_volumes", g.volume_count, &lbl, None);
            res.gauge(
                "powermax_srdf_group_capacity_bytes",
                g.capacity_bytes,
                &lbl,
                None,
            );
        }
    }
    for inst in reading.performance.get("RDFA").into_iter().flatten() {
        let lbl = [("srdf_group", inst.id.as_str())];
        let at = inst.timestamp_ms;
        let m = &inst.metrics;
        res.gauge(
            "powermax_srdf_group_throughput_bytes",
            bytes_per_sec(m.get("RDF_R1_R2_MBs").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_srdf_group_response_time_usec",
            usec(m.get("RdfResponseTime").copied()),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_srdf_group_cycle_time_seconds",
            m.get("AvgCycleTime").copied(),
            &lbl,
            at,
        );
    }
    for inst in reading.performance.get("RDFS").into_iter().flatten() {
        let lbl = [("srdf_group", inst.id.as_str())];
        let at = inst.timestamp_ms;
        let m = &inst.metrics;
        res.gauge(
            "powermax_srdf_group_throughput_bytes",
            bytes_per_sec(
                m.get("HostMBWritten")
                    .copied()
                    .or_else(|| m.get("HostMBs").copied()),
            ),
            &lbl,
            at,
        );
        res.gauge(
            "powermax_srdf_group_response_time_usec",
            usec(
                m.get("RDFS_WriteResponseTime")
                    .copied()
                    .or_else(|| m.get("WriteResponseTime").copied()),
            ),
            &lbl,
            at,
        );
    }
}

pub(super) fn powermax_counts(reading: &PowerMaxArrayReading) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    let mut set_count = |kind: &str, len: Option<usize>| {
        if let Some(l) = len {
            counts.insert(
                kind.to_string(),
                reading.totals.get(kind).copied().unwrap_or(l),
            );
        }
    };
    set_count(
        KIND_STORAGE_GROUP,
        reading.storage_groups.as_ref().map(Vec::len),
    );
    set_count(RESOURCE_KIND_VOLUME, reading.volumes.as_ref().map(Vec::len));
    set_count(KIND_SRP, reading.srps.as_ref().map(Vec::len));
    set_count(KIND_DIRECTOR, reading.directors.as_ref().map(Vec::len));
    set_count(
        RESOURCE_KIND_NETWORK_INTERFACE,
        reading.ports.as_ref().map(Vec::len),
    );
    set_count(KIND_SRDF_GROUP, reading.srdf_groups.as_ref().map(Vec::len));
    counts
}

// ---------------- Poller execution ----------------
