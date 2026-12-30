//! HPE 3PAR / Primera / Alletra 9000 WSAPI OTLP metric builder.

use super::*;

// ---------------- OTLP Builder ----------------

pub(super) fn build_wsapi_otlp(
    r: &WsapiReading,
    time_ms: i64,
    scope_version: &str,
    max_payload_bytes: usize,
) -> (Value, usize, Vec<&'static str>) {
    let mut res =
        StorageArrayOtlpResource::new(&[(HPE_WSAPI_SERIAL_ATTR, &r.system.identifier)], time_ms);

    res.gauge(
        "hpewsapi_array_info",
        Some(1.0),
        &[
            ("serial_number", &r.system.identifier),
            (
                "array_name",
                r.system.name.as_deref().unwrap_or(&r.system.identifier),
            ),
            ("model", r.system.model.as_deref().unwrap_or("")),
            (
                "system_version",
                r.system.system_version.as_deref().unwrap_or(""),
            ),
            ("wsapi_version", &r.wsapi_version),
        ],
        None,
    );
    res.gauge(
        "hpewsapi_array_performance_collection",
        Some(if r.is_performance_collected { 1.0 } else { 0.0 }),
        &[],
        None,
    );

    for &ep in &r.listed_endpoints {
        let cnt = match ep {
            "array" => r.alerts.len(),
            "cpgs" => r.cpgs.len(),
            "volumes" => r.volumes.len(),
            "hosts" => r.hosts.len(),
            "nodes" => r.nodes.len(),
            "disks" => r.disks.len(),
            "ports" => r.ports.len(),
            "remote_copy_groups" => r.rcgs.len(),
            _ => 0,
        };
        res.gauge(
            "hpewsapi_inventory_listed",
            Some(cnt as f64),
            &[("scrape_endpoint", ep)],
            None,
        );
    }

    res.gauge(
        "hpewsapi_array_capacity_total_bytes",
        r.capacity.total_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_capacity_used_bytes",
        r.capacity.used_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_capacity_free_bytes",
        r.capacity.free_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_capacity_failed_bytes",
        r.capacity.failed_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_capacity_used_percent",
        r.capacity.used_percent,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_data_reduction_ratio",
        r.capacity.data_reduction_ratio,
        &[],
        None,
    );
    res.gauge(
        "hpewsapi_array_compaction_ratio",
        r.capacity.compaction_ratio,
        &[],
        None,
    );

    if let Some(perf) = &r.array_perf {
        res.gauge("hpewsapi_array_read_iops", Some(perf.read_iops), &[], None);
        res.gauge(
            "hpewsapi_array_write_iops",
            Some(perf.write_iops),
            &[],
            None,
        );
        res.gauge(
            "hpewsapi_array_read_throughput_bytes",
            Some(perf.read_bytes_per_sec),
            &[],
            None,
        );
        res.gauge(
            "hpewsapi_array_write_throughput_bytes",
            Some(perf.write_bytes_per_sec),
            &[],
            None,
        );
        res.gauge(
            "hpewsapi_array_latency_usec",
            perf.read_latency_usec,
            &[("operation", "read")],
            None,
        );
        res.gauge(
            "hpewsapi_array_latency_usec",
            perf.write_latency_usec,
            &[("operation", "write")],
            None,
        );
    }
    res.gauge(
        "hpewsapi_array_cpu_busy_percent",
        r.peak_cpu_percent,
        &[],
        None,
    );

    for a in &r.alerts {
        res.gauge(
            "hpewsapi_alert_open",
            Some(1.0),
            &[
                ("alert_id", &a.id),
                ("severity", a.severity),
                ("component", a.component.as_deref().unwrap_or("")),
                ("message_code", a.message_code.as_deref().unwrap_or("")),
                ("description", &a.description),
            ],
            None,
        );
    }

    for c in &r.cpgs {
        let lbl = [("cpg", c.name.as_str())];
        res.gauge(
            "hpewsapi_cpg_info",
            Some(1.0),
            &[
                ("cpg", &c.name),
                ("status", &c.status),
                ("status_detail", c.status_detail.as_deref().unwrap_or("")),
                ("domain", c.domain.as_deref().unwrap_or("")),
                ("raid_type", c.raid_type.as_deref().unwrap_or("")),
                ("disk_type", c.disk_type.as_deref().unwrap_or("")),
            ],
            None,
        );
        if c.is_not_normal {
            res.gauge(
                "hpewsapi_cpg_not_normal",
                Some(1.0),
                &[("cpg", &c.name), ("status", &c.status)],
                None,
            );
        }
        res.gauge(
            "hpewsapi_cpg_capacity_total_bytes",
            c.total_bytes,
            &lbl,
            None,
        );
        res.gauge("hpewsapi_cpg_capacity_used_bytes", c.used_bytes, &lbl, None);
        res.gauge(
            "hpewsapi_cpg_growth_limit_bytes",
            c.growth_limit_bytes,
            &lbl,
            None,
        );
        res.gauge(
            "hpewsapi_cpg_capacity_used_percent",
            c.used_percent,
            &lbl,
            None,
        );
        res.gauge("hpewsapi_cpg_volumes", Some(c.volume_count), &lbl, None);
    }

    append_wsapi_volume_and_host_metrics(&mut res, r);
    append_wsapi_hardware_and_rcg_metrics(&mut res, r);

    let mut dropped = Vec::new();
    let mut built = res.build(scope_version);
    if serde_json::to_vec(&built)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
        > max_payload_bytes
        && res.drop_metrics("hpewsapi_volume_") > 0
    {
        res.drop_datapoints("hpewsapi_inventory_listed", "scrape_endpoint", "volumes");
        dropped.push("volumes");
        built = res.build(scope_version);
    }
    if serde_json::to_vec(&built)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
        > max_payload_bytes
        && res.drop_metrics("hpewsapi_disk_") > 0
    {
        res.drop_datapoints("hpewsapi_inventory_listed", "scrape_endpoint", "disks");
        dropped.push("physical disks");
        built = res.build(scope_version);
    }
    (built, res.datapoint_count(), dropped)
}

fn append_wsapi_volume_and_host_metrics(res: &mut StorageArrayOtlpResource, r: &WsapiReading) {
    for v in &r.volumes {
        let lbl = [("volume", v.name.as_str())];
        res.gauge(
            "hpewsapi_volume_info",
            Some(1.0),
            &[
                ("volume", &v.name),
                ("status", &v.status),
                ("cpg", v.cpg.as_deref().unwrap_or("")),
                (
                    "provisioning_type",
                    v.provisioning_type.as_deref().unwrap_or(""),
                ),
                ("wwn", v.wwn.as_deref().unwrap_or("")),
            ],
            None,
        );
        res.gauge(
            "hpewsapi_volume_capacity_bytes",
            v.capacity_bytes,
            &lbl,
            None,
        );
        res.gauge("hpewsapi_volume_used_bytes", v.used_bytes, &lbl, None);
        res.gauge(
            "hpewsapi_volume_snapshot_used_bytes",
            v.snapshot_used_bytes,
            &lbl,
            None,
        );
        res.gauge(
            "hpewsapi_volume_data_reduction_ratio",
            v.data_reduction_ratio,
            &lbl,
            None,
        );
        if let Some(p) = &v.perf {
            res.gauge(
                "hpewsapi_volume_read_latency_usec",
                p.read_latency_usec,
                &lbl,
                None,
            );
            res.gauge(
                "hpewsapi_volume_write_latency_usec",
                p.write_latency_usec,
                &lbl,
                None,
            );
            res.gauge("hpewsapi_volume_read_iops", p.read_iops, &lbl, None);
            res.gauge("hpewsapi_volume_write_iops", p.write_iops, &lbl, None);
            res.gauge(
                "hpewsapi_volume_read_throughput_bytes",
                p.read_bytes_per_sec,
                &lbl,
                None,
            );
            res.gauge(
                "hpewsapi_volume_write_throughput_bytes",
                p.write_bytes_per_sec,
                &lbl,
                None,
            );
        }
    }

    for h in &r.hosts {
        let lbl = [("host", h.name.as_str())];
        res.gauge(
            "hpewsapi_host_info",
            Some(1.0),
            &[
                ("host", &h.name),
                ("status", h.status),
                ("persona", h.persona.as_deref().unwrap_or("")),
                ("domain", h.domain.as_deref().unwrap_or("")),
                ("os", h.os.as_deref().unwrap_or("")),
            ],
            None,
        );
        res.gauge(
            "hpewsapi_host_active_paths",
            Some(h.active_paths),
            &lbl,
            None,
        );
        res.gauge("hpewsapi_host_vluns", Some(h.vlun_count), &lbl, None);
    }
}

fn append_wsapi_hardware_and_rcg_metrics(res: &mut StorageArrayOtlpResource, r: &WsapiReading) {
    for n in &r.nodes {
        let lbl = [("node", n.name.as_str()), ("component", n.name.as_str())];
        let is_master = if n.is_master { "true" } else { "false" };
        res.gauge(
            "hpewsapi_node_info",
            Some(1.0),
            &[
                ("node", &n.name),
                ("component", &n.name),
                ("status", &n.status),
                ("is_master", is_master),
                ("model", n.model.as_deref().unwrap_or("")),
                ("system_version", n.system_version.as_deref().unwrap_or("")),
            ],
            None,
        );
        if n.is_offline {
            res.gauge(
                "hpewsapi_node_offline",
                Some(1.0),
                &[
                    ("node", &n.name),
                    ("component", &n.name),
                    ("status", &n.status),
                ],
                None,
            );
        }
        res.gauge(
            "hpewsapi_node_cpu_busy_percent",
            n.cpu_busy_percent,
            &lbl,
            None,
        );
    }

    for d in &r.disks {
        let lbl = [("disk", d.name.as_str()), ("component", d.name.as_str())];
        res.gauge(
            "hpewsapi_disk_info",
            Some(1.0),
            &[
                ("disk", &d.name),
                ("component", &d.name),
                ("status", &d.status),
                ("disk_type", d.disk_type.as_deref().unwrap_or("")),
                ("manufacturer", d.manufacturer.as_deref().unwrap_or("")),
                ("model", d.model.as_deref().unwrap_or("")),
                ("firmware", d.firmware.as_deref().unwrap_or("")),
                ("position", d.position.as_deref().unwrap_or("")),
            ],
            None,
        );
        if d.is_unhealthy {
            res.gauge(
                "hpewsapi_disk_unhealthy",
                Some(1.0),
                &[
                    ("disk", &d.name),
                    ("component", &d.name),
                    ("status", &d.status),
                ],
                None,
            );
        }
        res.gauge("hpewsapi_disk_capacity_bytes", d.capacity_bytes, &lbl, None);
        res.gauge(
            "hpewsapi_disk_temperature_celsius",
            d.temperature_celsius,
            &lbl,
            None,
        );
    }

    for p in &r.ports {
        let lbl = [
            ("port", p.port_id.as_str()),
            ("component", p.port_id.as_str()),
        ];
        let in_use = if p.in_use { "true" } else { "false" };
        res.gauge(
            "hpewsapi_port_info",
            Some(1.0),
            &[
                ("port", &p.port_id),
                ("component", &p.port_id),
                ("status", &p.link_state),
                ("failover_state", p.failover_state.as_deref().unwrap_or("")),
                ("mode", p.mode.as_deref().unwrap_or("")),
                ("port_type", p.port_type.as_deref().unwrap_or("")),
                ("protocol", p.protocol.as_deref().unwrap_or("")),
                ("in_use", in_use),
            ],
            None,
        );
        if p.is_offline {
            res.gauge(
                "hpewsapi_port_offline",
                Some(1.0),
                &[
                    ("port", &p.port_id),
                    ("component", &p.port_id),
                    ("status", &p.link_state),
                    ("protocol", p.protocol.as_deref().unwrap_or("")),
                ],
                None,
            );
        }
        res.gauge(
            "hpewsapi_port_speed_bytes",
            p.speed_bytes_per_sec,
            &lbl,
            None,
        );
        if let Some(perf) = &p.perf {
            res.gauge(
                "hpewsapi_port_read_throughput_bytes",
                perf.read_bytes_per_sec,
                &lbl,
                None,
            );
            res.gauge(
                "hpewsapi_port_write_throughput_bytes",
                perf.write_bytes_per_sec,
                &lbl,
                None,
            );
            res.gauge("hpewsapi_port_iops", perf.iops, &lbl, None);
            res.gauge("hpewsapi_port_busy_percent", perf.busy_percent, &lbl, None);
        }
    }

    for rcg in &r.rcgs {
        let lbl = [("rcg", rcg.name.as_str())];
        res.gauge(
            "hpewsapi_rcg_info",
            Some(1.0),
            &[
                ("rcg", &rcg.name),
                ("status", &rcg.status),
                ("mode", rcg.mode.as_deref().unwrap_or("")),
                ("role", rcg.role.as_deref().unwrap_or("")),
                ("target", rcg.target.as_deref().unwrap_or("")),
                ("sync_status", rcg.sync_status.as_deref().unwrap_or("")),
            ],
            None,
        );
        if rcg.is_not_healthy {
            res.gauge(
                "hpewsapi_rcg_not_healthy",
                Some(1.0),
                &[
                    ("rcg", &rcg.name),
                    ("status", &rcg.status),
                    ("sync_status", rcg.sync_status.as_deref().unwrap_or("")),
                ],
                None,
            );
        }
        res.gauge("hpewsapi_rcg_volumes", Some(rcg.volume_count), &lbl, None);
    }
}
