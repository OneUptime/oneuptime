//! HPE Nimble / Alletra 5000/6000 OTLP metric builder.

use super::*;

// ---------------- OTLP Builder ----------------

pub(super) fn build_nimble_resource(
    r: &NimbleReading,
    time_ms: i64,
    scope_version: &str,
    include_volumes: bool,
    include_disks: bool,
) -> (Value, usize) {
    let mut res = StorageArrayOtlpResource::new(
        &[
            ("storage.array.name", &r.identity.name),
            ("storage.system", STORAGE_SYSTEM_HPE_NIMBLE),
            (HPE_NIMBLE_ID_ATTR, &r.identity.identifier),
        ],
        time_ms,
    );

    let array_count_str = r.identity.array_count.to_string();
    res.gauge(
        "hpenimble_array_info",
        Some(1.0),
        &[
            (
                "group_id",
                r.identity
                    .group_id
                    .as_deref()
                    .unwrap_or(&r.identity.identifier),
            ),
            (
                "serial_number",
                r.identity.serial_number.as_deref().unwrap_or(""),
            ),
            ("array_name", &r.identity.name),
            ("model", r.identity.model.as_deref().unwrap_or("")),
            ("os_version", r.identity.os_version.as_deref().unwrap_or("")),
            ("array_count", &array_count_str),
        ],
        None,
    );

    for &ep in &r.listed_endpoints {
        if (!include_volumes && ep == "volumes") || (!include_disks && ep == "disks") {
            continue;
        }
        res.gauge(
            "hpenimble_inventory_listed",
            Some(1.0),
            &[("scrape_endpoint", ep)],
            None,
        );
    }

    res.gauge(
        "hpenimble_array_capacity_total_bytes",
        r.capacity.total_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_capacity_used_bytes",
        r.capacity.used_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_capacity_free_bytes",
        r.capacity.free_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_capacity_used_percent",
        r.capacity.used_percent,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_snapshot_used_bytes",
        r.capacity.snapshot_used_bytes,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_data_reduction_ratio",
        r.capacity.data_reduction_ratio,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_compression_ratio",
        r.capacity.compression_ratio,
        &[],
        None,
    );
    res.gauge(
        "hpenimble_array_dedupe_ratio",
        r.capacity.dedupe_ratio,
        &[],
        None,
    );

    if let Some(perf) = &r.array_perf {
        res.gauge(
            "hpenimble_array_latency_usec",
            perf.read_latency_usec,
            &[("operation", "read")],
            None,
        );
        res.gauge(
            "hpenimble_array_latency_usec",
            perf.write_latency_usec,
            &[("operation", "write")],
            None,
        );
        res.gauge("hpenimble_array_read_iops", Some(perf.read_iops), &[], None);
        res.gauge(
            "hpenimble_array_write_iops",
            Some(perf.write_iops),
            &[],
            None,
        );
        res.gauge(
            "hpenimble_array_read_throughput_bytes",
            Some(perf.read_bytes_per_sec),
            &[],
            None,
        );
        res.gauge(
            "hpenimble_array_write_throughput_bytes",
            Some(perf.write_bytes_per_sec),
            &[],
            None,
        );
    }

    for alarm in &r.alarms {
        res.gauge(
            "hpenimble_alarm_open",
            Some(1.0),
            &[
                ("alarm_id", &alarm.id),
                ("severity", alarm.severity),
                ("category", alarm.category.as_deref().unwrap_or("")),
                ("object_name", alarm.object_name.as_deref().unwrap_or("")),
                ("description", &alarm.description),
            ],
            None,
        );
    }

    for p in &r.pools {
        let af = match p.all_flash {
            Some(true) => "true",
            Some(false) => "false",
            None => "",
        };
        let dd = match p.dedupe_enabled {
            Some(true) => "true",
            Some(false) => "false",
            None => "",
        };
        res.gauge(
            "hpenimble_pool_info",
            Some(1.0),
            &[
                ("pool", &p.name),
                ("status", &p.status),
                ("all_flash", af),
                ("dedupe_enabled", dd),
            ],
            None,
        );
        let lbl = [("pool", p.name.as_str())];
        res.gauge(
            "hpenimble_pool_capacity_total_bytes",
            p.total_bytes,
            &lbl,
            None,
        );
        res.gauge(
            "hpenimble_pool_capacity_used_bytes",
            p.used_bytes,
            &lbl,
            None,
        );
        res.gauge(
            "hpenimble_pool_capacity_used_percent",
            p.used_percent,
            &lbl,
            None,
        );
        res.gauge("hpenimble_pool_volumes", Some(p.volume_count), &lbl, None);
    }

    if include_volumes {
        for v in &r.volumes {
            res.gauge(
                "hpenimble_volume_info",
                Some(1.0),
                &[
                    ("volume", &v.name),
                    ("pool", v.pool.as_deref().unwrap_or("")),
                    ("status", &v.status),
                    ("provisioning_type", &v.provisioning_type),
                    ("serial_number", v.serial_number.as_deref().unwrap_or("")),
                    ("perf_policy", v.perf_policy.as_deref().unwrap_or("")),
                ],
                None,
            );
            let lbl = [("volume", v.name.as_str())];
            res.gauge(
                "hpenimble_volume_capacity_bytes",
                v.capacity_bytes,
                &lbl,
                None,
            );
            res.gauge("hpenimble_volume_used_bytes", v.used_bytes, &lbl, None);
            res.gauge(
                "hpenimble_volume_snapshot_used_bytes",
                v.snapshot_used_bytes,
                &lbl,
                None,
            );
            res.gauge(
                "hpenimble_volume_data_reduction_ratio",
                v.data_reduction_ratio,
                &lbl,
                None,
            );
            res.gauge(
                "hpenimble_volume_read_latency_usec",
                v.read_latency_usec,
                &lbl,
                None,
            );
            res.gauge(
                "hpenimble_volume_write_latency_usec",
                v.write_latency_usec,
                &lbl,
                None,
            );
            res.gauge("hpenimble_volume_read_iops", v.read_iops, &lbl, None);
            res.gauge("hpenimble_volume_write_iops", v.write_iops, &lbl, None);
            res.gauge(
                "hpenimble_volume_read_throughput_bytes",
                v.read_bytes_per_sec,
                &lbl,
                None,
            );
            res.gauge(
                "hpenimble_volume_write_throughput_bytes",
                v.write_bytes_per_sec,
                &lbl,
                None,
            );
        }
    }

    append_nimble_hardware_and_partner_metrics(&mut res, r, include_disks);

    let dp = res.datapoint_count();
    (
        res.build_with_scope(HPE_NIMBLE_SCOPE_NAME, scope_version),
        dp,
    )
}

fn append_nimble_hardware_and_partner_metrics(
    res: &mut StorageArrayOtlpResource,
    r: &NimbleReading,
    include_disks: bool,
) {
    for h in &r.hosts {
        res.gauge(
            "hpenimble_host_info",
            Some(1.0),
            &[
                ("host", &h.name),
                ("protocol", h.protocol.as_deref().unwrap_or("")),
                ("status", h.status),
            ],
            None,
        );
        let lbl = [("host", h.name.as_str())];
        res.gauge(
            "hpenimble_host_initiators",
            Some(h.initiator_count),
            &lbl,
            None,
        );
        res.gauge("hpenimble_host_volumes", Some(h.volume_count), &lbl, None);
    }

    for c in &r.controllers {
        res.gauge(
            "hpenimble_controller_info",
            Some(1.0),
            &[
                ("component", &c.name),
                ("array_name", c.array_name.as_deref().unwrap_or("")),
                ("status", &c.status),
                ("status_detail", &c.status_detail),
                ("model", c.model.as_deref().unwrap_or("")),
                ("os_version", c.os_version.as_deref().unwrap_or("")),
            ],
            None,
        );
        if c.is_unhealthy {
            res.gauge(
                "hpenimble_controller_unhealthy",
                Some(1.0),
                &[
                    ("component", &c.name),
                    ("array_name", c.array_name.as_deref().unwrap_or("")),
                    ("status", &c.status),
                    ("status_detail", &c.status_detail),
                ],
                None,
            );
        }
        res.gauge(
            "hpenimble_controller_temperature_celsius",
            c.temperature_celsius,
            &[
                ("component", &c.name),
                ("array_name", c.array_name.as_deref().unwrap_or("")),
            ],
            None,
        );
    }

    if include_disks {
        for d in &r.disks {
            res.gauge(
                "hpenimble_disk_info",
                Some(1.0),
                &[
                    ("component", &d.name),
                    ("array_name", d.array_name.as_deref().unwrap_or("")),
                    ("status", &d.status),
                    ("status_detail", d.status_detail.as_deref().unwrap_or("")),
                    ("disk_type", d.disk_type.as_deref().unwrap_or("")),
                    ("model", d.model.as_deref().unwrap_or("")),
                    ("firmware", d.firmware.as_deref().unwrap_or("")),
                    ("position", d.position.as_deref().unwrap_or("")),
                ],
                None,
            );
            if d.is_unhealthy {
                res.gauge(
                    "hpenimble_disk_unhealthy",
                    Some(1.0),
                    &[
                        ("component", &d.name),
                        ("array_name", d.array_name.as_deref().unwrap_or("")),
                        ("status", &d.status),
                        ("status_detail", d.status_detail.as_deref().unwrap_or("")),
                    ],
                    None,
                );
            }
            let lbl = [("component", d.name.as_str())];
            res.gauge(
                "hpenimble_disk_capacity_bytes",
                d.capacity_bytes,
                &lbl,
                None,
            );
            res.gauge(
                "hpenimble_disk_temperature_celsius",
                d.temperature_celsius,
                &lbl,
                None,
            );
        }
    }

    for s in &r.shelves {
        res.gauge(
            "hpenimble_shelf_info",
            Some(1.0),
            &[
                ("component", &s.name),
                ("array_name", s.array_name.as_deref().unwrap_or("")),
                ("status", &s.status),
                ("status_detail", s.status_detail.as_deref().unwrap_or("")),
                ("model", s.model.as_deref().unwrap_or("")),
                ("position", s.position.as_deref().unwrap_or("")),
            ],
            None,
        );
        if s.is_unhealthy {
            res.gauge(
                "hpenimble_shelf_unhealthy",
                Some(1.0),
                &[
                    ("component", &s.name),
                    ("array_name", s.array_name.as_deref().unwrap_or("")),
                    ("status", &s.status),
                    ("status_detail", s.status_detail.as_deref().unwrap_or("")),
                ],
                None,
            );
        }
        res.gauge(
            "hpenimble_shelf_temperature_celsius",
            s.temperature_celsius,
            &[("component", &s.name)],
            None,
        );
    }

    for p in &r.ports {
        let in_use = if p.in_use { "true" } else { "false" };
        res.gauge(
            "hpenimble_port_info",
            Some(1.0),
            &[
                ("component", &p.name),
                ("array_name", p.array_name.as_deref().unwrap_or("")),
                ("status", &p.status),
                ("protocol", p.protocol),
                ("port_type", p.port_type.as_deref().unwrap_or("")),
                ("in_use", in_use),
            ],
            None,
        );
        if p.is_offline {
            res.gauge(
                "hpenimble_port_offline",
                Some(1.0),
                &[
                    ("component", &p.name),
                    ("array_name", p.array_name.as_deref().unwrap_or("")),
                    ("status", &p.status),
                    ("protocol", p.protocol),
                ],
                None,
            );
        }
        res.gauge(
            "hpenimble_port_speed_bytes",
            p.speed_bytes_per_sec,
            &[("component", &p.name)],
            None,
        );
    }

    for rp in &r.partners {
        let paused = if rp.paused { "true" } else { "false" };
        res.gauge(
            "hpenimble_partner_info",
            Some(1.0),
            &[
                ("partner", &rp.name),
                ("status", rp.status),
                ("status_detail", rp.status_detail.as_deref().unwrap_or("")),
                ("target", rp.target.as_deref().unwrap_or("")),
                ("partner_type", rp.partner_type.as_deref().unwrap_or("")),
                ("paused", paused),
            ],
            None,
        );
        if rp.is_unhealthy {
            res.gauge(
                "hpenimble_partner_unhealthy",
                Some(1.0),
                &[
                    ("partner", &rp.name),
                    ("status", rp.status),
                    ("target", rp.target.as_deref().unwrap_or("")),
                    ("status_detail", rp.status_detail.as_deref().unwrap_or("")),
                ],
                None,
            );
        }
    }
}

pub(super) fn build_nimble_otlp(
    reading: &NimbleReading,
    time_ms: i64,
    scope_version: &str,
    max_payload_bytes: usize,
) -> (Value, usize, Vec<&'static str>) {
    let (full, dp) = build_nimble_resource(reading, time_ms, scope_version, true, true);
    if serde_json::to_vec(&full)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
        <= max_payload_bytes
    {
        return (full, dp, Vec::new());
    }
    let (no_vols, dp) = build_nimble_resource(reading, time_ms, scope_version, false, true);
    if serde_json::to_vec(&no_vols)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
        <= max_payload_bytes
    {
        return (no_vols, dp, vec!["volumes"]);
    }
    let (trimmed, dp) = build_nimble_resource(reading, time_ms, scope_version, false, false);
    (trimmed, dp, vec!["volumes", "disks"])
}
