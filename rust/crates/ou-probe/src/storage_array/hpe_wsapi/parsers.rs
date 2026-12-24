//! HPE 3PAR / Primera / Alletra 9000 WSAPI pure response structs and parsers.

use super::*;

// ---------------- Pure parsers ----------------

pub(super) fn map_enum(val: Option<&Value>, table: &[(i64, &str)], fallback: &str) -> String {
    if let Some(n) = json_to_f64(val) {
        let k = n as i64;
        if let Some((_, name)) = table.iter().find(|(id, _)| *id == k) {
            return (*name).to_string();
        }
    }
    json_to_text(val)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| fallback.to_string())
}

pub(super) fn map_enum_opt(val: Option<&Value>, table: &[(i64, &str)]) -> Option<String> {
    if let Some(n) = json_to_f64(val) {
        let k = n as i64;
        if let Some((_, name)) = table.iter().find(|(id, _)| *id == k) {
            return Some((*name).to_string());
        }
    }
    json_to_text(val)
}

pub(super) fn mib_to_bytes(val: Option<&Value>) -> Option<f64> {
    json_to_f64(val)
        .filter(|n| *n >= 0.0)
        .map(|n| (n * MIB_TO_BYTES).round())
}

pub(super) fn valid_ratio(val: Option<&Value>) -> Option<f64> {
    json_to_f64(val).filter(|n| *n > 0.0 && *n < MAX_VALID_RATIO)
}

pub(super) const RESOURCE_STATES: &[(i64, &str)] =
    &[(1, "normal"), (2, "degraded"), (3, "failed"), (4, "new")];
pub(super) const PROVISIONING_TYPES: &[(i64, &str)] = &[
    (1, "Full (FPVV)"),
    (2, "Thin (TPVV)"),
    (3, "Snapshot"),
    (4, "Peer"),
    (5, "Unknown"),
    (6, "Dedup (TDVV)"),
    (7, "Dedup Store (DDS)"),
];
pub(super) const RAID_TYPES: &[(i64, &str)] =
    &[(1, "RAID0"), (2, "RAID1"), (3, "RAID5"), (4, "RAID6")];
pub(super) const DISK_TYPES: &[(i64, &str)] = &[(1, "FC"), (2, "NL"), (3, "SSD")];
pub(super) const PORT_LINK_STATES: &[(i64, &str)] = &[
    (1, "config_wait"),
    (2, "alpa_wait"),
    (3, "login_wait"),
    (4, "ready"),
    (5, "loss_sync"),
    (6, "error_state"),
    (7, "unknown"),
    (8, "nonparticipate"),
    (9, "coredump"),
    (10, "offline"),
    (11, "fwdead"),
    (12, "idle_for_reset"),
    (13, "dhcp_in_progress"),
    (14, "pending_reset"),
];
pub(super) const PORT_FAILOVER_STATES: &[(i64, &str)] = &[
    (1, "none"),
    (2, "failover_pending"),
    (3, "failed_over"),
    (4, "active"),
    (5, "active_down"),
    (6, "active_failed"),
    (7, "failback_pending"),
];
pub(super) const PORT_MODES: &[(i64, &str)] = &[
    (1, "Suspended"),
    (2, "Target"),
    (3, "Initiator"),
    (4, "Peer"),
];
pub(super) const PORT_TYPES: &[(i64, &str)] = &[
    (1, "Host"),
    (2, "Disk"),
    (3, "Free"),
    (4, "iPort"),
    (5, "RCFC"),
    (6, "Peer"),
    (7, "RCIP"),
    (8, "iSCSI"),
    (9, "CNA"),
    (10, "FS"),
    (11, "NVMe"),
];
pub(super) const PORT_PROTOCOLS: &[(i64, &str)] = &[
    (1, "FC"),
    (2, "iSCSI"),
    (3, "FCoE"),
    (4, "IP"),
    (5, "SAS"),
    (6, "NVMe"),
];
pub(super) const RCG_ROLES: &[(i64, &str)] = &[
    (1, "Primary"),
    (2, "Secondary"),
    (3, "Primary-Rev"),
    (4, "Secondary-Rev"),
];
pub(super) const RCG_MODES: &[(i64, &str)] = &[
    (1, "Sync"),
    (2, "Periodic"),
    (3, "Async"),
    (4, "SyncLongDistance"),
];
pub(super) const RCG_STATES: &[(i64, &str)] = &[
    (1, "new"),
    (2, "starting"),
    (3, "started"),
    (4, "restart"),
    (5, "stopped"),
    (6, "failsafe"),
    (7, "logging"),
];
pub(super) const RCG_SYNC_STATUSES: &[(i64, &str)] = &[
    (1, "new"),
    (2, "syncing"),
    (3, "synced"),
    (4, "not_synced"),
    (5, "stale"),
    (6, "new_pre_synced"),
    (7, "new_synced_from_snap"),
    (8, "stopped"),
    (9, "failsafe"),
    (10, "logging"),
];
pub(super) const HOST_PERSONAS: &[(i64, &str)] = &[
    (1, "Generic"),
    (2, "Generic-ALUA"),
    (6, "Generic-legacy"),
    (7, "HPUX-legacy"),
    (8, "AIX-legacy"),
    (9, "EGENERA"),
    (10, "ONTAP-legacy"),
    (11, "VMware"),
    (12, "OpenVMS"),
    (13, "HPUX"),
    (15, "WindowsServer"),
];

#[derive(Debug, Clone)]
pub(super) struct WsapiSystem {
    pub(super) identifier: String,
    pub(super) name: Option<String>,
    pub(super) model: Option<String>,
    pub(super) system_version: Option<String>,
    pub(super) master_node: Option<i64>,
    pub(super) online_nodes: Vec<i64>,
    pub(super) total_nodes: Option<i64>,
    pub(super) total_capacity_mib: Option<f64>,
    pub(super) allocated_capacity_mib: Option<f64>,
    pub(super) free_capacity_mib: Option<f64>,
    pub(super) failed_capacity_mib: Option<f64>,
    pub(super) data_reduction_ratio: Option<f64>,
    pub(super) compaction_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiCapacity {
    pub(super) total_bytes: Option<f64>,
    pub(super) used_bytes: Option<f64>,
    pub(super) free_bytes: Option<f64>,
    pub(super) failed_bytes: Option<f64>,
    pub(super) used_percent: Option<f64>,
    pub(super) data_reduction_ratio: Option<f64>,
    pub(super) compaction_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiCpg {
    pub(super) name: String,
    pub(super) domain: Option<String>,
    pub(super) status: String,
    pub(super) status_detail: Option<String>,
    pub(super) raid_type: Option<String>,
    pub(super) disk_type: Option<String>,
    pub(super) total_bytes: Option<f64>,
    pub(super) used_bytes: Option<f64>,
    pub(super) growth_limit_bytes: Option<f64>,
    pub(super) used_percent: Option<f64>,
    pub(super) volume_count: f64,
    pub(super) is_not_normal: bool,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiVolumePerf {
    pub(super) read_iops: Option<f64>,
    pub(super) write_iops: Option<f64>,
    pub(super) read_bytes_per_sec: Option<f64>,
    pub(super) write_bytes_per_sec: Option<f64>,
    pub(super) read_latency_usec: Option<f64>,
    pub(super) write_latency_usec: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiArrayPerf {
    pub(super) read_iops: f64,
    pub(super) write_iops: f64,
    pub(super) read_bytes_per_sec: f64,
    pub(super) write_bytes_per_sec: f64,
    pub(super) read_latency_usec: Option<f64>,
    pub(super) write_latency_usec: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiPortPerf {
    pub(super) read_bytes_per_sec: Option<f64>,
    pub(super) write_bytes_per_sec: Option<f64>,
    pub(super) iops: Option<f64>,
    pub(super) busy_percent: Option<f64>,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiVolume {
    pub(super) name: String,
    pub(super) wwn: Option<String>,
    pub(super) status: String,
    pub(super) provisioning_type: Option<String>,
    pub(super) cpg: Option<String>,
    pub(super) capacity_bytes: Option<f64>,
    pub(super) used_bytes: Option<f64>,
    pub(super) snapshot_used_bytes: Option<f64>,
    pub(super) data_reduction_ratio: Option<f64>,
    pub(super) perf: Option<WsapiVolumePerf>,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiHost {
    pub(super) name: String,
    pub(super) domain: Option<String>,
    pub(super) persona: Option<String>,
    pub(super) os: Option<String>,
    pub(super) active_paths: f64,
    pub(super) vlun_count: f64,
    pub(super) status: &'static str,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiNode {
    pub(super) name: String,
    pub(super) status: String,
    pub(super) is_master: bool,
    pub(super) model: Option<String>,
    pub(super) system_version: Option<String>,
    pub(super) cpu_busy_percent: Option<f64>,
    pub(super) is_offline: bool,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiDisk {
    pub(super) name: String,
    pub(super) status: String,
    pub(super) disk_type: Option<String>,
    pub(super) capacity_bytes: Option<f64>,
    pub(super) manufacturer: Option<String>,
    pub(super) model: Option<String>,
    pub(super) firmware: Option<String>,
    pub(super) position: Option<String>,
    pub(super) temperature_celsius: Option<f64>,
    pub(super) is_unhealthy: bool,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiPort {
    pub(super) port_id: String,
    pub(super) link_state: String,
    pub(super) failover_state: Option<String>,
    pub(super) mode: Option<String>,
    pub(super) port_type: Option<String>,
    pub(super) protocol: Option<String>,
    pub(super) speed_bytes_per_sec: Option<f64>,
    pub(super) in_use: bool,
    pub(super) is_offline: bool,
    pub(super) perf: Option<WsapiPortPerf>,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiRcg {
    pub(super) name: String,
    pub(super) target: Option<String>,
    pub(super) role: Option<String>,
    pub(super) mode: Option<String>,
    pub(super) status: String,
    pub(super) sync_status: Option<String>,
    pub(super) volume_count: f64,
    pub(super) is_not_healthy: bool,
}

#[derive(Debug, Clone)]
pub(super) struct WsapiAlert {
    pub(super) id: String,
    pub(super) severity: &'static str,
    pub(super) component: Option<String>,
    pub(super) message_code: Option<String>,
    pub(super) description: String,
}

pub(super) struct WsapiReading {
    pub(super) wsapi_version: String,
    pub(super) system: WsapiSystem,
    pub(super) capacity: WsapiCapacity,
    pub(super) cpgs: Vec<WsapiCpg>,
    pub(super) volumes: Vec<WsapiVolume>,
    pub(super) hosts: Vec<WsapiHost>,
    pub(super) nodes: Vec<WsapiNode>,
    pub(super) disks: Vec<WsapiDisk>,
    pub(super) ports: Vec<WsapiPort>,
    pub(super) rcgs: Vec<WsapiRcg>,
    pub(super) alerts: Vec<WsapiAlert>,
    pub(super) array_perf: Option<WsapiArrayPerf>,
    pub(super) peak_cpu_percent: Option<f64>,
    pub(super) is_performance_collected: bool,
    pub(super) listed_endpoints: Vec<&'static str>,
}

pub(super) fn read_system(raw: &JsonObj) -> Option<WsapiSystem> {
    let serial = json_to_text(raw.get("serialNumber"));
    let name = json_to_text(raw.get("name"));
    let id = json_to_text(raw.get("id"));
    let identifier =
        sanitize_storage_identifier(&[serial.as_deref(), name.as_deref(), id.as_deref()])?;
    let online_nodes = raw
        .get("onlineNodes")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| json_to_f64(Some(v)).map(|n| n as i64))
                .collect()
        })
        .unwrap_or_default();
    let eff = raw.get("capacityEfficiency").and_then(Value::as_object);
    Some(WsapiSystem {
        identifier,
        name,
        model: json_to_text(raw.get("model")),
        system_version: json_to_text(raw.get("systemVersion")),
        master_node: json_to_f64(raw.get("masterNode")).map(|n| n as i64),
        online_nodes,
        total_nodes: json_to_f64(raw.get("totalNodes")).map(|n| n as i64),
        total_capacity_mib: json_to_f64(raw.get("totalCapacityMiB")),
        allocated_capacity_mib: json_to_f64(raw.get("allocatedCapacityMiB")),
        free_capacity_mib: json_to_f64(raw.get("freeCapacityMiB")),
        failed_capacity_mib: json_to_f64(raw.get("failedCapacityMiB")),
        data_reduction_ratio: eff.and_then(|e| {
            valid_ratio(e.get("dataReduction")).or_else(|| valid_ratio(e.get("deduplication")))
        }),
        compaction_ratio: eff.and_then(|e| valid_ratio(e.get("compaction"))),
    })
}

pub(super) fn read_capacity(raw: Option<&JsonObj>, sys: &WsapiSystem) -> WsapiCapacity {
    let all_cap = raw
        .and_then(|r| r.get("allCapacity"))
        .and_then(Value::as_object);
    let allocated = all_cap
        .and_then(|a| a.get("allocated"))
        .and_then(Value::as_object);
    let eff = all_cap
        .and_then(|a| a.get("capacityEfficiency"))
        .and_then(Value::as_object)
        .or_else(|| {
            raw.and_then(|r| r.get("capacityEfficiency"))
                .and_then(Value::as_object)
        });

    let total_mib = all_cap
        .and_then(|a| json_to_f64(a.get("totalMiB")))
        .or(sys.total_capacity_mib);
    let alloc_mib = allocated
        .and_then(|a| json_to_f64(a.get("totalAllocatedMiB")))
        .or(sys.allocated_capacity_mib);
    let free_mib = all_cap
        .and_then(|a| json_to_f64(a.get("freeMiB")))
        .or_else(|| allocated.and_then(|a| json_to_f64(a.get("freeMiB"))))
        .or(sys.free_capacity_mib);
    let failed_mib = all_cap
        .and_then(|a| json_to_f64(a.get("failedCapacityMiB")))
        .or_else(|| allocated.and_then(|a| json_to_f64(a.get("failedCapacityMiB"))))
        .or(sys.failed_capacity_mib);

    let total_bytes = total_mib
        .filter(|n| *n >= 0.0)
        .map(|n| (n * MIB_TO_BYTES).round());
    let mut used_bytes = alloc_mib
        .filter(|n| *n >= 0.0)
        .map(|n| (n * MIB_TO_BYTES).round());
    let mut free_bytes = free_mib
        .filter(|n| *n >= 0.0)
        .map(|n| (n * MIB_TO_BYTES).round());
    let failed_bytes = failed_mib
        .filter(|n| *n >= 0.0)
        .map(|n| (n * MIB_TO_BYTES).round());
    if let (Some(t), None, Some(f)) = (total_bytes, used_bytes, free_bytes) {
        used_bytes = Some((t - f).max(0.0));
    } else if let (Some(t), Some(u), None) = (total_bytes, used_bytes, free_bytes) {
        free_bytes = Some((t - u).max(0.0));
    }
    let used_percent = match (total_bytes.filter(|t| *t > 0.0), used_bytes) {
        (Some(t), Some(u)) => Some(((u / t) * 100.0).clamp(0.0, 100.0)),
        _ => None,
    };
    let drr = eff
        .and_then(|e| {
            valid_ratio(e.get("dataReduction")).or_else(|| valid_ratio(e.get("deduplication")))
        })
        .or(sys.data_reduction_ratio);
    let comp = eff
        .and_then(|e| valid_ratio(e.get("compaction")))
        .or(sys.compaction_ratio);
    WsapiCapacity {
        total_bytes,
        used_bytes,
        free_bytes,
        failed_bytes,
        used_percent,
        data_reduction_ratio: drr,
        compaction_ratio: comp,
    }
}

pub(super) fn read_cpg(raw: &JsonObj) -> Option<WsapiCpg> {
    let name = json_to_text(raw.get("name"))?;
    let status = map_enum(raw.get("state"), RESOURCE_STATES, "normal");
    let is_not_normal = status == "degraded" || status == "failed";
    let usr = raw.get("UsrUsage").and_then(Value::as_object);
    let sa = raw.get("SAUsage").and_then(Value::as_object);
    let sd = raw.get("SDUsage").and_then(Value::as_object);
    let has_usage = usr.is_some() || sa.is_some() || sd.is_some();
    let total_bytes = has_usage.then(|| {
        let mib = usr
            .and_then(|u| json_to_f64(u.get("totalMiB")))
            .unwrap_or(0.0)
            + sa.and_then(|u| json_to_f64(u.get("totalMiB")))
                .unwrap_or(0.0)
            + sd.and_then(|u| json_to_f64(u.get("totalMiB")))
                .unwrap_or(0.0);
        (mib * MIB_TO_BYTES).round()
    });
    let used_bytes = has_usage.then(|| {
        let mib = usr
            .and_then(|u| json_to_f64(u.get("usedMiB")))
            .unwrap_or(0.0)
            + sa.and_then(|u| json_to_f64(u.get("usedMiB")))
                .unwrap_or(0.0)
            + sd.and_then(|u| json_to_f64(u.get("usedMiB")))
                .unwrap_or(0.0);
        (mib * MIB_TO_BYTES).round()
    });
    let sd_growth = raw.get("SDGrowth").and_then(Value::as_object);
    let growth_limit_bytes = sd_growth
        .and_then(|g| json_to_f64(g.get("limitMiB")))
        .filter(|m| *m > 0.0)
        .map(|m| (m * MIB_TO_BYTES).round());
    let denom = growth_limit_bytes.filter(|b| *b > 0.0).or(total_bytes);
    let used_percent = match (denom.filter(|d| *d > 0.0), used_bytes) {
        (Some(d), Some(u)) => Some(((u / d) * 100.0).clamp(0.0, 100.0)),
        _ => None,
    };
    let layout = raw.get("LDLayout").and_then(Value::as_object).or_else(|| {
        sd_growth
            .and_then(|g| g.get("LDLayout"))
            .and_then(Value::as_object)
    });
    let raid_type = layout.and_then(|l| map_enum_opt(l.get("RAIDType"), RAID_TYPES));
    let disk_type = layout
        .and_then(|l| l.get("diskPatterns"))
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_object)
        .and_then(|p| map_enum_opt(p.get("diskType"), DISK_TYPES));
    let volume_count = json_to_f64(raw.get("numTPVVs")).unwrap_or(0.0)
        + json_to_f64(raw.get("numFPVVs")).unwrap_or(0.0)
        + json_to_f64(raw.get("numTDVVs")).unwrap_or(0.0);
    let mut details = Vec::new();
    for (key, lbl) in [("failedStates", "failed"), ("degradedStates", "degraded")] {
        if let Some(arr) = raw
            .get(key)
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        {
            let joined: Vec<String> = arr
                .iter()
                .map(|v| json_to_text(Some(v)).unwrap_or_else(|| v.to_string()))
                .collect();
            details.push(format!("{lbl}: {}", joined.join(", ")));
        }
    }
    Some(WsapiCpg {
        name,
        domain: json_to_text(raw.get("domain")),
        status,
        status_detail: (!details.is_empty()).then(|| details.join("; ")),
        raid_type,
        disk_type,
        total_bytes,
        used_bytes,
        growth_limit_bytes,
        used_percent,
        volume_count,
        is_not_normal,
    })
}

pub(super) fn read_volume(
    raw: &JsonObj,
    perf_by_vol: &HashMap<String, WsapiVolumePerf>,
) -> Option<WsapiVolume> {
    let name = json_to_text(raw.get("name"))?;
    if name.starts_with('.') {
        return None;
    }
    let u_mib = raw
        .get("userSpace")
        .and_then(Value::as_object)
        .and_then(|o| json_to_f64(o.get("usedMiB")));
    let s_mib = raw
        .get("snapshotSpace")
        .and_then(Value::as_object)
        .and_then(|o| json_to_f64(o.get("usedMiB")));
    let a_mib = raw
        .get("adminSpace")
        .and_then(Value::as_object)
        .and_then(|o| json_to_f64(o.get("usedMiB")));
    let used_bytes = (u_mib.is_some() || s_mib.is_some() || a_mib.is_some()).then(|| {
        ((u_mib.unwrap_or(0.0) + s_mib.unwrap_or(0.0) + a_mib.unwrap_or(0.0)) * MIB_TO_BYTES)
            .round()
    });
    let eff = raw.get("capacityEfficiency").and_then(Value::as_object);
    let perf = perf_by_vol.get(&name).cloned();
    Some(WsapiVolume {
        name,
        wwn: json_to_text(raw.get("wwn")),
        status: map_enum(raw.get("state"), RESOURCE_STATES, "normal"),
        provisioning_type: map_enum_opt(raw.get("provisioningType"), PROVISIONING_TYPES),
        cpg: json_to_text(raw.get("userCPG")).or_else(|| json_to_text(raw.get("cpgName"))),
        capacity_bytes: mib_to_bytes(raw.get("sizeMiB")),
        used_bytes,
        snapshot_used_bytes: s_mib
            .filter(|n| *n >= 0.0)
            .map(|n| (n * MIB_TO_BYTES).round()),
        data_reduction_ratio: eff.and_then(|e| {
            valid_ratio(e.get("dataReduction")).or_else(|| valid_ratio(e.get("compaction")))
        }),
        perf,
    })
}

pub(super) fn read_host(raw: &JsonObj, vlun_counts: &HashMap<String, usize>) -> Option<WsapiHost> {
    let name = json_to_text(raw.get("name"))?;
    let fc = raw.get("FCPaths").and_then(Value::as_array);
    let iscsi = raw.get("iSCSIPaths").and_then(Value::as_array);
    let mut total_paths = 0usize;
    let mut active_paths = 0usize;
    for entry in fc.into_iter().flatten().chain(iscsi.into_iter().flatten()) {
        total_paths += 1;
        if let Some(obj) = entry.as_object() {
            if obj.get("portPos").is_some_and(|v| !v.is_null()) {
                active_paths += 1;
            }
        }
    }
    let status = if total_paths > 0 && active_paths == 0 {
        "no paths"
    } else {
        "online"
    };
    let vlun_count = vlun_counts.get(&name).copied().unwrap_or(0) as f64;
    Some(WsapiHost {
        name,
        domain: json_to_text(raw.get("domain")),
        persona: map_enum_opt(raw.get("persona"), HOST_PERSONAS),
        os: raw
            .get("descriptors")
            .and_then(Value::as_object)
            .and_then(|d| json_to_text(d.get("os"))),
        active_paths: active_paths as f64,
        vlun_count,
        status,
    })
}

pub(super) fn read_nodes(
    raw_nodes: Option<&[JsonObj]>,
    sys: &WsapiSystem,
    cpu_by_node: &HashMap<String, f64>,
) -> Vec<WsapiNode> {
    let mut nodes = Vec::new();
    if let Some(list) = raw_nodes.filter(|l| !l.is_empty()) {
        for raw in list {
            let Some(nid) = json_to_f64(raw.get("id"))
                .or_else(|| json_to_f64(raw.get("node")))
                .map(|n| n as i64)
            else {
                continue;
            };
            let name = json_to_text(raw.get("name")).unwrap_or_else(|| format!("Node {nid}"));
            let status = if let Some(s) = raw.get("state").and_then(Value::as_str) {
                s.trim().to_ascii_lowercase()
            } else {
                match json_to_f64(raw.get("state")).map(|n| n as i64) {
                    Some(1) => "online".to_string(),
                    Some(2) => "degraded".to_string(),
                    Some(3) => "offline".to_string(),
                    _ => {
                        if sys.online_nodes.contains(&nid) {
                            "online".to_string()
                        } else {
                            "offline".to_string()
                        }
                    }
                }
            };
            let is_offline = !matches!(status.as_str(), "online" | "ok" | "normal");
            let cpu = cpu_by_node
                .get(&nid.to_string())
                .or_else(|| cpu_by_node.get(&name))
                .copied();
            nodes.push(WsapiNode {
                name,
                status,
                is_master: raw.get("master").and_then(Value::as_bool) == Some(true)
                    || raw.get("isMaster").and_then(Value::as_bool) == Some(true)
                    || sys.master_node == Some(nid),
                model: json_to_text(raw.get("model")).or_else(|| sys.model.clone()),
                system_version: json_to_text(raw.get("version"))
                    .or_else(|| sys.system_version.clone()),
                cpu_busy_percent: cpu,
                is_offline,
            });
        }
        return nodes;
    }

    let count = sys
        .total_nodes
        .or_else(|| sys.online_nodes.iter().max().map(|m| m + 1))
        .unwrap_or(0)
        .max(0);
    for nid in 0..count {
        let online = sys.online_nodes.contains(&nid);
        let name = format!("Node {nid}");
        let cpu = cpu_by_node
            .get(&nid.to_string())
            .or_else(|| cpu_by_node.get(&name))
            .copied();
        nodes.push(WsapiNode {
            name,
            status: if online { "online" } else { "offline" }.to_string(),
            is_master: sys.master_node == Some(nid),
            model: sys.model.clone(),
            system_version: sys.system_version.clone(),
            cpu_busy_percent: cpu,
            is_offline: !online,
        });
    }
    nodes
}

pub(super) fn read_disk(raw: &JsonObj) -> Option<WsapiDisk> {
    let name = json_to_text(raw.get("name"))
        .or_else(|| json_to_text(raw.get("id")).map(|id| format!("PD {id}")))?;
    let status = map_enum(raw.get("state"), RESOURCE_STATES, "normal");
    let is_unhealthy = status == "degraded" || status == "failed";
    let mut position = json_to_text(raw.get("position"));
    if position.is_none() {
        if let Some(pos) = raw.get("position").and_then(Value::as_object) {
            if let Some(cage) = json_to_text(pos.get("cage")) {
                let mut parts = vec![cage];
                if let Some(mag) =
                    json_to_text(pos.get("sled")).or_else(|| json_to_text(pos.get("magazine")))
                {
                    parts.push(mag);
                }
                if let Some(dp) =
                    json_to_text(pos.get("diskPos")).or_else(|| json_to_text(pos.get("disk")))
                {
                    parts.push(dp);
                }
                position = Some(parts.join(":"));
            }
        } else if let Some(cage) = json_to_text(raw.get("cage")) {
            position = Some(format!("Cage {cage}"));
        }
    }
    Some(WsapiDisk {
        name,
        status,
        disk_type: map_enum_opt(raw.get("type"), DISK_TYPES),
        capacity_bytes: mib_to_bytes(raw.get("totalSizeMiB"))
            .or_else(|| mib_to_bytes(raw.get("sizeMiB"))),
        manufacturer: json_to_text(raw.get("manufacturer"))
            .or_else(|| json_to_text(raw.get("vendor"))),
        model: json_to_text(raw.get("model")),
        firmware: json_to_text(raw.get("fwVersion"))
            .or_else(|| json_to_text(raw.get("firmwareVersion"))),
        position,
        temperature_celsius: json_to_f64(raw.get("temperature")),
        is_unhealthy,
    })
}

pub(super) fn format_port_pos(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    let obj = v.as_object()?;
    let node = json_to_f64(obj.get("node"))? as i64;
    let slot = json_to_f64(obj.get("slot"))? as i64;
    let card_port =
        json_to_f64(obj.get("cardPort")).or_else(|| json_to_f64(obj.get("port")))? as i64;
    Some(format!("{node}:{slot}:{card_port}"))
}

pub(super) fn parse_wsapi_port_speed(raw: &JsonObj) -> Option<f64> {
    let val = raw.get("speed").or_else(|| raw.get("linkSpeed"));
    if let Some(n) = json_to_f64(val).filter(|n| *n > 0.0) {
        return Some(if n >= 1000.0 {
            (n * MBPS_TO_BYTES_PER_SEC).round()
        } else {
            (n * GBPS_TO_BYTES_PER_SEC).round()
        });
    }
    let text = json_to_text(val)?.to_ascii_lowercase();
    let mut num_str = String::new();
    let mut rest = "";
    for (idx, ch) in text.char_indices() {
        if ch.is_ascii_digit() || ch == '.' {
            num_str.push(ch);
        } else if !num_str.is_empty() {
            rest = text[idx..].trim_start();
            break;
        }
    }
    let num: f64 = num_str.parse().ok()?;
    if rest.starts_with("gb") {
        Some((num * GBPS_TO_BYTES_PER_SEC).round())
    } else if rest.starts_with("mb") {
        Some((num * MBPS_TO_BYTES_PER_SEC).round())
    } else {
        None
    }
}

pub(super) fn read_port(
    raw: &JsonObj,
    perf_by_port: &HashMap<String, WsapiPortPerf>,
) -> Option<WsapiPort> {
    let port_id = format_port_pos(raw.get("portPos")).or_else(|| {
        match (
            json_to_text(raw.get("node")),
            json_to_text(raw.get("slot")),
            json_to_text(raw.get("port")),
        ) {
            (Some(n), Some(s), Some(p)) => Some(format!("{n}:{s}:{p}")),
            _ => None,
        }
    })?;
    let link_state = map_enum(
        raw.get("linkState").or_else(|| raw.get("state")),
        PORT_LINK_STATES,
        "unknown",
    );
    let failover_state =
        map_enum_opt(raw.get("failoverState"), PORT_FAILOVER_STATES).filter(|s| s != "none");
    let port_type = map_enum_opt(raw.get("type"), PORT_TYPES);
    let in_use = !port_type
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("free"));
    let is_offline = in_use && link_state != "ready";
    let perf = perf_by_port.get(&port_id).cloned();
    Some(WsapiPort {
        port_id,
        link_state,
        failover_state,
        mode: map_enum_opt(raw.get("mode"), PORT_MODES),
        port_type,
        protocol: map_enum_opt(raw.get("protocol"), PORT_PROTOCOLS),
        speed_bytes_per_sec: parse_wsapi_port_speed(raw),
        in_use,
        is_offline,
        perf,
    })
}

pub(super) fn read_rcg(raw: &JsonObj) -> Option<WsapiRcg> {
    let name = json_to_text(raw.get("name"))?;
    let primary = raw
        .get("targets")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().find_map(Value::as_object));
    let group_state = map_enum(
        primary
            .and_then(|p| p.get("state"))
            .or_else(|| raw.get("state")),
        RCG_STATES,
        "started",
    );
    let sync_status = primary
        .and_then(|p| p.get("syncStatus"))
        .map(|s| map_enum(Some(s), RCG_SYNC_STATUSES, "synced"));
    let bad_group = matches!(group_state.as_str(), "stopped" | "failsafe" | "logging");
    let bad_sync = sync_status.as_deref().is_some_and(|s| {
        matches!(
            s,
            "not_synced" | "stale" | "stopped" | "failsafe" | "logging"
        )
    });
    let is_not_healthy = bad_group || bad_sync;
    let status = if bad_sync {
        sync_status.clone().unwrap_or(group_state)
    } else {
        group_state
    };
    let volume_count = raw
        .get("volumes")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0) as f64;
    Some(WsapiRcg {
        name,
        target: primary.and_then(|p| json_to_text(p.get("targetName"))),
        role: map_enum_opt(
            primary
                .and_then(|p| p.get("role"))
                .or_else(|| raw.get("role")),
            RCG_ROLES,
        ),
        mode: map_enum_opt(
            primary
                .and_then(|p| p.get("mode"))
                .or_else(|| raw.get("mode")),
            RCG_MODES,
        ),
        status,
        sync_status,
        volume_count,
        is_not_healthy,
    })
}

pub(super) fn read_alert(raw: &JsonObj) -> Option<WsapiAlert> {
    if let Some(st_num) = json_to_f64(raw.get("state")) {
        if (st_num as i64) != 1 {
            return None;
        }
    } else if let Some(st_txt) = json_to_text(raw.get("state")) {
        if !matches!(
            st_txt.to_ascii_lowercase().as_str(),
            "new" | "unacknowledged" | "open" | "active"
        ) {
            return None;
        }
    }
    let severity = if let Some(n) = json_to_f64(raw.get("severity")) {
        let sn = n as i64;
        if sn <= 2 {
            "critical"
        } else if sn <= 4 {
            "warning"
        } else {
            return None;
        }
    } else {
        match json_to_text(raw.get("severity"))
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "fatal" | "critical" | "major" => "critical",
            "minor" | "degraded" | "warning" => "warning",
            _ => return None,
        }
    };
    let id = json_to_text(raw.get("id"))
        .or_else(|| json_to_text(raw.get("serialNumber")))
        .unwrap_or_else(|| "unknown".to_string());
    let component = json_to_text(raw.get("component"))
        .or_else(|| json_to_text(raw.get("resourceName")))
        .or_else(|| json_to_text(raw.get("associatedResource")));
    let message_code =
        json_to_text(raw.get("messageCode")).or_else(|| json_to_text(raw.get("alertCode")));
    let description: String = json_to_text(raw.get("message"))
        .or_else(|| json_to_text(raw.get("description")))
        .or_else(|| message_code.clone())
        .unwrap_or_else(|| format!("HPE alert {id}"))
        .chars()
        .take(300)
        .collect();
    Some(WsapiAlert {
        id,
        severity,
        component,
        message_code,
        description,
    })
}

pub(super) fn read_rwt(val: Option<&Value>) -> (Option<f64>, Option<f64>, Option<f64>) {
    let Some(obj) = val.and_then(Value::as_object) else {
        return (None, None, None);
    };
    (
        json_to_f64(obj.get("read")),
        json_to_f64(obj.get("write")),
        json_to_f64(obj.get("total")),
    )
}

pub(super) fn read_vlun_statistics(
    raw: Option<&JsonObj>,
) -> (HashMap<String, WsapiVolumePerf>, Option<WsapiArrayPerf>) {
    let mut by_volume = HashMap::new();
    let Some(members) = raw
        .and_then(|r| r.get("members"))
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    else {
        return (by_volume, None);
    };

    #[derive(Default)]
    struct Acc {
        ri: f64,
        wi: f64,
        rb: f64,
        wb: f64,
        rl_w: f64,
        wl_w: f64,
        rl_fb: f64,
        rl_cnt: usize,
        wl_fb: f64,
        wl_cnt: usize,
    }
    let mut accs: HashMap<String, Acc> = HashMap::new();
    let (mut tot_ri, mut tot_wi, mut tot_rb, mut tot_wb) = (0.0, 0.0, 0.0, 0.0);
    let (mut arr_rl_w, mut arr_wl_w, mut saw) = (0.0, 0.0, false);

    for m in members.iter().filter_map(Value::as_object) {
        let (io_r, io_w, _) = read_rwt(m.get("IO"));
        let (kb_r, kb_w, _) = read_rwt(m.get("KBytes").or_else(|| m.get("Kbytes")));
        let (ms_r, ms_w, _) = read_rwt(m.get("serviceTimeMS"));
        let ri = io_r.unwrap_or(0.0).max(0.0);
        let wi = io_w.unwrap_or(0.0).max(0.0);
        let rb = (kb_r.unwrap_or(0.0) * KIB_TO_BYTES).max(0.0);
        let wb = (kb_w.unwrap_or(0.0) * KIB_TO_BYTES).max(0.0);
        let rl = ms_r.filter(|v| *v >= 0.0).map(|v| v * MS_TO_USEC);
        let wl = ms_w.filter(|v| *v >= 0.0).map(|v| v * MS_TO_USEC);
        if io_r.or(io_w).or(kb_r).or(kb_w).or(rl).or(wl).is_none() {
            continue;
        }
        saw = true;
        tot_ri += ri;
        tot_wi += wi;
        tot_rb += rb;
        tot_wb += wb;
        if let Some(r) = rl.filter(|_| ri > 0.0) {
            arr_rl_w += r * ri;
        }
        if let Some(w) = wl.filter(|_| wi > 0.0) {
            arr_wl_w += w * wi;
        }
        let vol_name = json_to_text(m.get("vvName"))
            .or_else(|| json_to_text(m.get("name")))
            .or_else(|| json_to_text(m.get("elementName")));
        let Some(vname) = vol_name.filter(|n| !n.starts_with('.')) else {
            continue;
        };
        let a = accs.entry(vname).or_default();
        a.ri += ri;
        a.wi += wi;
        a.rb += rb;
        a.wb += wb;
        if let Some(r) = rl {
            a.rl_w += r * ri;
            a.rl_fb += r;
            a.rl_cnt += 1;
        }
        if let Some(w) = wl {
            a.wl_w += w * wi;
            a.wl_fb += w;
            a.wl_cnt += 1;
        }
    }

    for (vname, a) in accs {
        let rl = if a.ri > 0.0 {
            Some(a.rl_w / a.ri)
        } else if a.rl_cnt > 0 {
            Some(a.rl_fb / a.rl_cnt as f64)
        } else {
            None
        };
        let wl = if a.wi > 0.0 {
            Some(a.wl_w / a.wi)
        } else if a.wl_cnt > 0 {
            Some(a.wl_fb / a.wl_cnt as f64)
        } else {
            None
        };
        by_volume.insert(
            vname,
            WsapiVolumePerf {
                read_iops: Some(a.ri),
                write_iops: Some(a.wi),
                read_bytes_per_sec: Some(a.rb),
                write_bytes_per_sec: Some(a.wb),
                read_latency_usec: rl,
                write_latency_usec: wl,
            },
        );
    }

    let array_perf = saw.then_some(WsapiArrayPerf {
        read_iops: tot_ri,
        write_iops: tot_wi,
        read_bytes_per_sec: tot_rb,
        write_bytes_per_sec: tot_wb,
        read_latency_usec: (tot_ri > 0.0).then_some(arr_rl_w / tot_ri),
        write_latency_usec: (tot_wi > 0.0).then_some(arr_wl_w / tot_wi),
    });
    (by_volume, array_perf)
}

pub(super) fn read_port_statistics(raw: Option<&JsonObj>) -> HashMap<String, WsapiPortPerf> {
    let mut by_port = HashMap::new();
    for m in raw
        .and_then(|r| r.get("members"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
    {
        let Some(pid) = format_port_pos(m.get("portPos")) else {
            continue;
        };
        let (io_r, io_w, io_t) = read_rwt(m.get("IO"));
        let (kb_r, kb_w, _) = read_rwt(m.get("KBytes").or_else(|| m.get("Kbytes")));
        let busy = json_to_f64(m.get("busyPct")).filter(|b| (0.0..=100.0).contains(b));
        let total_iops = io_t
            .or_else(|| {
                (io_r.is_some() || io_w.is_some())
                    .then(|| io_r.unwrap_or(0.0) + io_w.unwrap_or(0.0))
            })
            .filter(|v| *v >= 0.0);
        let read = kb_r.filter(|v| *v >= 0.0).map(|v| v * KIB_TO_BYTES);
        let write = kb_w.filter(|v| *v >= 0.0).map(|v| v * KIB_TO_BYTES);
        if read.or(write).or(total_iops).or(busy).is_none() {
            continue;
        }
        by_port.insert(
            pid,
            WsapiPortPerf {
                read_bytes_per_sec: read,
                write_bytes_per_sec: write,
                iops: total_iops,
                busy_percent: busy,
            },
        );
    }
    by_port
}

pub(super) fn read_cpu_statistics(raw: Option<&JsonObj>) -> (HashMap<String, f64>, Option<f64>) {
    let mut samples: HashMap<String, Vec<f64>> = HashMap::new();
    for m in raw
        .and_then(|r| r.get("members"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
    {
        let Some(node_txt) = json_to_text(m.get("node")) else {
            continue;
        };
        let pct = json_to_f64(m.get("totalPct"))
            .or_else(|| json_to_f64(m.get("busyPct")))
            .or_else(|| json_to_f64(m.get("idlePct")).map(|i| (100.0 - i).clamp(0.0, 100.0)))
            .or_else(|| {
                let u = json_to_f64(m.get("userPct"));
                let s = json_to_f64(m.get("sysPct"));
                (u.is_some() || s.is_some())
                    .then(|| (u.unwrap_or(0.0) + s.unwrap_or(0.0)).clamp(0.0, 100.0))
            });
        if let Some(p) = pct.filter(|p| (0.0..=100.0).contains(p)) {
            samples.entry(node_txt).or_default().push(p);
        }
    }
    let mut by_node = HashMap::new();
    let mut peak: Option<f64> = None;
    for (k, vals) in samples {
        let avg = vals.iter().sum::<f64>() / vals.len() as f64;
        by_node.insert(k, avg);
        peak = Some(peak.map_or(avg, |p| p.max(avg)));
    }
    (by_node, peak)
}
