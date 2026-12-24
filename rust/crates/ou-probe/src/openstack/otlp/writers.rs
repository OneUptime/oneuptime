//! OpenStack OTLP metric writers for storage, networking, orchestration, and optional services.

use super::*;

pub(super) fn write_volume(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackVolumeInventory) {
    for s in inv.services.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_str(
            "uuid",
            &stable_cinder_service_uuid(s.host.as_deref(), s.binary.as_deref()),
        );
        l.push_opt("hostname", s.host.as_deref());
        l.push_opt("service", s.binary.as_deref());
        l.push_opt("adminState", s.status.as_deref());
        l.push_opt("zone", s.zone.as_deref());
        l.push_opt("disabledReason", s.disabled_reason.as_deref());
        w.add(
            "agent_state",
            &l,
            Some(if s.state.as_deref() == Some("up") {
                1.0
            } else {
                0.0
            }),
        );
    }

    for pool in inv.pools.as_deref().unwrap_or(&[]) {
        let rbd = if is_openstack_rbd_protocol(pool.storage_protocol.as_deref()) {
            parse_openstack_rbd_location(pool.location_info.as_deref())
        } else {
            None
        };
        let mut l = LabelList::new();
        l.push_opt("name", pool.name.as_deref());
        l.push_opt("volume_backend_name", pool.backend_name.as_deref());
        l.push_opt("vendor_name", pool.vendor_name.as_deref());
        l.push_opt("storage_protocol", pool.storage_protocol.as_deref());
        l.push_opt("ceph_fsid", rbd.as_ref().map(|r| r.fsid.as_str()));
        l.push_opt(
            "ceph_pool",
            rbd.as_ref().and_then(|r| r.pool_name.as_deref()),
        );
        w.add("pool_capacity_free_gb", &l, pool.free_capacity_gb);
        w.add("pool_capacity_total_gb", &l, pool.total_capacity_gb);
    }

    if let Some(ref volumes) = inv.volumes {
        let mut by_status: BTreeMap<String, usize> = VOLUME_STATUSES
            .iter()
            .map(|s| ((*s).to_string(), 0))
            .collect();
        w.add("volumes", &LabelList::new(), Some(volumes.len() as f64));
        for v in volumes {
            let st = v.status.as_deref().unwrap_or("");
            *by_status.entry(st.to_string()).or_insert(0) += 1;

            let mut lgb = LabelList::new();
            lgb.push_opt("id", v.id.as_deref());
            lgb.push_opt("name", v.name.as_deref());
            lgb.push_opt("status", v.status.as_deref());
            lgb.push_opt("availability_zone", v.availability_zone.as_deref());
            lgb.push_opt("bootable", v.bootable.as_deref());
            lgb.push_opt("tenant_id", v.tenant_id.as_deref());
            lgb.push_opt("user_id", v.user_id.as_deref());
            lgb.push_opt("volume_type", v.volume_type.as_deref());
            lgb.push_opt("server_id", v.server_id.as_deref());
            lgb.push_opt("pool", v.pool_name.as_deref());
            lgb.push_opt("image_id", v.image_id.as_deref());
            lgb.push_opt("updated_at", v.updated_at.as_deref());
            w.add("volume_gb", &lgb, v.size_gb);

            let mut lst = LabelList::new();
            lst.push_opt("id", v.id.as_deref());
            lst.push_opt("name", v.name.as_deref());
            lst.push_opt("status", v.status.as_deref());
            lst.push_opt("bootable", v.bootable.as_deref());
            lst.push_opt("tenant_id", v.tenant_id.as_deref());
            lst.push_opt_f64("size", v.size_gb);
            lst.push_opt("volume_type", v.volume_type.as_deref());
            lst.push_opt("server_id", v.server_id.as_deref());
            w.add(
                "volume_status",
                &lst,
                Some(volume_status_code(v.status.as_deref())),
            );
        }
        for (status, count) in by_status {
            let mut l = LabelList::new();
            l.push_str("status", &status);
            w.add("volume_status_counter", &l, Some(count as f64));
        }
    }

    if let Some(ref snapshots) = inv.snapshots {
        w.add("snapshots", &LabelList::new(), Some(snapshots.len() as f64));
        for s in snapshots {
            let mut l = LabelList::new();
            l.push_opt("id", s.id.as_deref());
            l.push_opt("name", s.name.as_deref());
            l.push_opt("status", s.status.as_deref());
            l.push_opt("tenant_id", s.tenant_id.as_deref());
            l.push_opt("volume_id", s.volume_id.as_deref());
            l.push_opt("created_at", s.created_at.as_deref());
            l.push_opt("updated_at", s.updated_at.as_deref());
            w.add("snapshot_gb", &l, s.size_gb);
        }
    }

    for b in inv.backups.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("id", b.id.as_deref());
        l.push_opt("name", b.name.as_deref());
        l.push_opt("status", b.status.as_deref());
        l.push_opt("tenant_id", b.tenant_id.as_deref());
        l.push_opt("volume_id", b.volume_id.as_deref());
        l.push_opt("availability_zone", b.availability_zone.as_deref());
        l.push_bool("is_incremental", b.is_incremental);
        l.push_opt("updated_at", b.updated_at.as_deref());
        w.add("backup_gb", &l, b.size_gb);
    }

    for proj in inv.limits.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("tenant", proj.project_name.as_deref());
        l.push_str("tenant_id", &proj.project_id);
        w.add("limits_volume_max_gb", &l, proj.volume_max_gb);
        w.add("limits_volume_used_gb", &l, proj.volume_used_gb);
        w.add("limits_backup_max_gb", &l, proj.backup_max_gb);
        w.add("limits_backup_used_gb", &l, proj.backup_used_gb);
        for (vt, &limit) in &proj.type_quota_gb {
            let mut vl = LabelList::new();
            vl.push_opt("tenant", proj.project_name.as_deref());
            vl.push_str("tenant_id", &proj.project_id);
            vl.push_str("volume_type", vt);
            w.add("volume_type_quota_gigabytes", &vl, Some(limit));
        }
    }
}

pub(super) fn write_image(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackImageInventory) {
    let Some(ref images) = inv.images else {
        return;
    };
    w.add("images", &LabelList::new(), Some(images.len() as f64));
    for img in images {
        let mut lb = LabelList::new();
        lb.push_opt("id", img.id.as_deref());
        lb.push_opt("name", img.name.as_deref());
        lb.push_opt("tenant_id", img.owner.as_deref());
        lb.push_opt("image_type", img.image_type.as_deref());
        lb.push_opt("updated_at", img.updated_at.as_deref());
        w.add("image_bytes", &lb, Some(img.size_bytes));

        if let Some(created_sec) = to_unix_seconds(img.created_at.as_deref()) {
            let mut lc = LabelList::new();
            lc.push_opt("id", img.id.as_deref());
            lc.push_opt("name", img.name.as_deref());
            lc.push_opt("tenant_id", img.owner.as_deref());
            lc.push_opt("visibility", img.visibility.as_deref());
            lc.push_bool("hidden", img.is_hidden);
            lc.push_bool("protected", img.is_protected);
            lc.push_opt("status", img.status.as_deref());
            w.add("image_created_at", &lc, Some(created_sec));
        }
    }
}

pub(super) fn write_bare_metal(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackBareMetalInventory) {
    for node in inv.nodes.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("id", node.uuid.as_deref());
        l.push_opt("name", node.name.as_deref());
        l.push_opt("provision_state", node.provision_state.as_deref());
        l.push_opt("power_state", node.power_state.as_deref());
        l.push_bool("maintenance", node.is_in_maintenance);
        l.push_opt("maintenance_reason", node.maintenance_reason.as_deref());
        l.push_opt("resource_class", node.resource_class.as_deref());
        l.push_bool("retired", node.is_retired);
        l.push_opt("retired_reason", node.retired_reason.as_deref());
        l.push_bool("console_enabled", node.is_console_enabled);
        l.push_opt("driver", node.driver.as_deref());
        l.push_opt("owner", node.owner.as_deref());
        l.push_opt("lessee", node.lessee.as_deref());
        l.push_opt("instance_uuid", node.instance_uuid.as_deref());
        l.push_opt("conductor", node.conductor.as_deref());
        l.push_opt("conductor_group", node.conductor_group.as_deref());
        l.push_opt("fault", node.fault.as_deref());
        l.push_opt(
            "target_provision_state",
            node.target_provision_state.as_deref(),
        );
        l.push_opt("target_power_state", node.target_power_state.as_deref());
        l.push_opt("last_error", node.last_error.as_deref());
        w.add("node", &l, Some(1.0));

        let mut times = LabelList::new();
        times.push_opt("id", node.uuid.as_deref());
        times.push_opt("name", node.name.as_deref());
        times.push_opt("provision_state", node.provision_state.as_deref());
        w.add(
            "node_provision_updated_at",
            &times,
            to_unix_seconds(node.provision_updated_at.as_deref()),
        );
        w.add(
            "node_updated_at",
            &times,
            to_unix_seconds(node.updated_at.as_deref()),
        );
    }

    for cond in inv.conductors.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("hostname", cond.hostname.as_deref());
        l.push_str("service", "ironic-conductor");
        l.push_opt("conductor_group", cond.conductor_group.as_deref());
        w.add(
            "agent_state",
            &l,
            Some(if cond.is_alive { 1.0 } else { 0.0 }),
        );
    }
}

pub(super) fn write_orchestration(
    w: &mut SeriesWriter<'_, '_>,
    inv: &OpenStackOrchestrationInventory,
) {
    if let Some(ref stacks) = inv.stacks {
        let mut counts: BTreeMap<String, usize> = STACK_STATUS_LIST
            .iter()
            .map(|(k, _)| ((*k).to_string(), 0))
            .collect();
        for stack in stacks {
            let st = stack.status.as_deref().unwrap_or("");
            *counts.entry(st.to_string()).or_insert(0) += 1;
            let mut l = LabelList::new();
            l.push_opt("id", stack.id.as_deref());
            l.push_opt("name", stack.name.as_deref());
            l.push_opt("project_id", stack.project_id.as_deref());
            l.push_opt("status", stack.status.as_deref());
            l.push_str(
                "status_reason",
                &to_bound(stack.status_reason.as_deref().unwrap_or("")),
            );
            l.push_opt("parent_id", stack.parent_id.as_deref());
            if let Some(ref res) = stack.resources {
                l.push_str("resources_read", "true");
                l.push_str("owned_instance_ids", &res.instance_ids.join(","));
                l.push_usize("owned_instance_count", res.instance_ids.len());
                l.push_str("owned_volume_ids", &res.volume_ids.join(","));
                l.push_usize("owned_volume_count", res.volume_ids.len());
            }
            w.add(
                "stack_status",
                &l,
                Some(stack_status_code(stack.status.as_deref())),
            );
        }
        for (status, count) in counts {
            let mut l = LabelList::new();
            l.push_str("status", &status);
            w.add("stack_status_counter", &l, Some(count as f64));
        }
    }

    for eng in inv.engines.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("hostname", eng.host.as_deref());
        l.push_opt("service", eng.binary.as_deref());
        l.push_opt("id", eng.id.as_deref());
        w.add("agent_state", &l, Some(if eng.is_up { 1.0 } else { 0.0 }));
    }
}

pub(super) fn write_container_infra(
    w: &mut SeriesWriter<'_, '_>,
    inv: &OpenStackContainerInfraInventory,
) {
    if let Some(ref clusters) = inv.clusters {
        w.add(
            "total_clusters",
            &LabelList::new(),
            Some(clusters.len() as f64),
        );
        for c in clusters {
            let mut lm = LabelList::new();
            lm.push_opt("uuid", c.uuid.as_deref());
            lm.push_opt("name", c.name.as_deref());
            lm.push_opt("stack_id", c.stack_id.as_deref());
            lm.push_opt("status", c.status.as_deref());
            lm.push_opt("project_id", c.project_id.as_deref());
            lm.push_opt_f64("node_count", c.node_count);
            w.add("cluster_masters", &lm, c.master_count);

            let mut ln = LabelList::new();
            ln.push_opt("uuid", c.uuid.as_deref());
            ln.push_opt("name", c.name.as_deref());
            ln.push_opt("stack_id", c.stack_id.as_deref());
            ln.push_opt("status", c.status.as_deref());
            ln.push_opt("project_id", c.project_id.as_deref());
            ln.push_opt_f64("master_count", c.master_count);
            w.add("cluster_nodes", &ln, c.node_count);

            let mut ls = LabelList::new();
            ls.push_opt("uuid", c.uuid.as_deref());
            ls.push_opt("name", c.name.as_deref());
            ls.push_opt("stack_id", c.stack_id.as_deref());
            ls.push_opt("status", c.status.as_deref());
            ls.push_opt("project_id", c.project_id.as_deref());
            ls.push_opt_f64("node_count", c.node_count);
            ls.push_opt_f64("master_count", c.master_count);
            ls.push_str(
                "status_reason",
                &to_bound(c.status_reason.as_deref().unwrap_or("")),
            );
            ls.push_opt("health_status", c.health_status.as_deref());
            ls.push_opt("cluster_template_id", c.cluster_template_id.as_deref());
            ls.push_opt("cluster_template_name", c.cluster_template_name.as_deref());
            ls.push_opt("coe_version", c.coe_version.as_deref());
            ls.push_opt("api_address", c.api_address.as_deref());
            w.add(
                "cluster_status",
                &ls,
                Some(cluster_status_code(c.status.as_deref())),
            );
        }
    }

    for cond in inv.conductors.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("hostname", cond.host.as_deref());
        l.push_opt("service", cond.binary.as_deref());
        l.push_str(
            "adminState",
            if cond.is_disabled {
                "disabled"
            } else {
                "enabled"
            },
        );
        l.push_opt("disabledReason", cond.disabled_reason.as_deref());
        w.add("agent_state", &l, Some(if cond.is_up { 1.0 } else { 0.0 }));
    }
}

pub(super) fn write_load_balancer(
    w: &mut SeriesWriter<'_, '_>,
    inv: &OpenStackLoadBalancerInventory,
) {
    if let Some(ref lbs) = inv.load_balancers {
        w.add(
            "total_loadbalancers",
            &LabelList::new(),
            Some(lbs.len() as f64),
        );
        for lb in lbs {
            let mut l = LabelList::new();
            l.push_opt("id", lb.id.as_deref());
            l.push_opt("name", lb.name.as_deref());
            l.push_opt("operating_status", lb.operating_status.as_deref());
            l.push_opt("project_id", lb.project_id.as_deref());
            l.push_opt("provider", lb.provider.as_deref());
            l.push_opt("provisioning_status", lb.provisioning_status.as_deref());
            l.push_opt("vip_address", lb.vip_address.as_deref());
            w.add(
                "loadbalancer_status",
                &l,
                Some(load_balancer_operating_code(lb.operating_status.as_deref())),
            );
        }
    }

    if let Some(ref pools) = inv.pools {
        w.add("total_pools", &LabelList::new(), Some(pools.len() as f64));
        for p in pools {
            let mut l = LabelList::new();
            l.push_opt("id", p.id.as_deref());
            l.push_opt("lb_algorithm", p.algorithm.as_deref());
            l.push_opt("loadbalancers", p.load_balancer_ids.as_deref());
            l.push_opt("name", p.name.as_deref());
            l.push_opt("operating_status", p.operating_status.as_deref());
            l.push_opt("project_id", p.project_id.as_deref());
            l.push_opt("protocol", p.protocol.as_deref());
            l.push_opt("provisioning_status", p.provisioning_status.as_deref());
            w.add(
                "pool_status",
                &l,
                Some(if p.provisioning_status.as_deref() == Some("ACTIVE") {
                    0.0
                } else {
                    -1.0
                }),
            );
        }
    }

    if let Some(ref amphorae) = inv.amphorae {
        w.add(
            "total_amphorae",
            &LabelList::new(),
            Some(amphorae.len() as f64),
        );
        for a in amphorae {
            let mut l = LabelList::new();
            l.push_opt("cert_expiration", a.cert_expiration.as_deref());
            l.push_opt("compute_id", a.compute_id.as_deref());
            l.push_opt("ha_ip", a.ha_ip.as_deref());
            l.push_opt("id", a.id.as_deref());
            l.push_opt("lb_network_ip", a.management_ip.as_deref());
            l.push_opt("loadbalancer_id", a.load_balancer_id.as_deref());
            l.push_opt("role", a.role.as_deref());
            l.push_opt("status", a.status.as_deref());
            w.add(
                "amphora_status",
                &l,
                Some(amphora_status_code(a.status.as_deref())),
            );
        }
    }

    for listener in inv.listeners.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("id", listener.id.as_deref());
        l.push_opt("name", listener.name.as_deref());
        l.push_opt("project_id", listener.project_id.as_deref());
        l.push_opt("loadbalancer_id", listener.load_balancer_id.as_deref());
        l.push_opt("default_pool_id", listener.default_pool_id.as_deref());
        l.push_opt("protocol", listener.protocol.as_deref());
        l.push_opt_f64("protocol_port", listener.protocol_port);
        l.push_opt(
            "provisioning_status",
            listener.provisioning_status.as_deref(),
        );
        l.push_opt("operating_status", listener.operating_status.as_deref());
        w.add("listener_status", &l, Some(1.0));
    }

    for m in inv.members.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("id", m.id.as_deref());
        l.push_opt("name", m.name.as_deref());
        l.push_str("pool_id", &m.pool_id);
        l.push_opt("project_id", m.project_id.as_deref());
        l.push_opt("address", m.address.as_deref());
        l.push_opt_f64("protocol_port", m.protocol_port);
        l.push_opt_f64("weight", m.weight);
        l.push_bool("backup", m.is_backup);
        l.push_opt("provisioning_status", m.provisioning_status.as_deref());
        l.push_opt("operating_status", m.operating_status.as_deref());
        w.add("member_status", &l, Some(1.0));
    }

    for r in inv.rates.as_deref().unwrap_or(&[]) {
        let prefix = match r.scope {
            OctaviaRateScope::Listener => "listener_stats",
            OctaviaRateScope::LoadBalancer => "stats",
        };
        let mut l = LabelList::new();
        l.push_str("id", &r.id);
        l.push_opt("name", r.name.as_deref());
        if r.scope == OctaviaRateScope::Listener {
            l.push_opt("loadbalancer_id", r.load_balancer_id.as_deref());
        }
        for (suffix, val) in [
            ("active_connections", r.active_connections),
            ("connections_per_second", r.connections_per_second),
            ("bytes_in_per_second", r.bytes_in_per_second),
            ("bytes_out_per_second", r.bytes_out_per_second),
            ("request_errors_per_second", r.request_errors_per_second),
        ] {
            if val.is_some() {
                w.add(&format!("{prefix}_{suffix}"), &l, val);
            }
        }
    }
}

pub(super) fn write_shared_file_systems(
    w: &mut SeriesWriter<'_, '_>,
    inv: &OpenStackSharedFileSystemsInventory,
) {
    if let Some(ref shares) = inv.shares {
        w.add(
            "shares_counter",
            &LabelList::new(),
            Some(shares.len() as f64),
        );
        let mut counts: BTreeMap<String, usize> = SHARE_COUNTED_STATUSES
            .iter()
            .map(|s| ((*s).to_string(), 0))
            .collect();
        for sh in shares {
            let st = sh.status.as_deref().unwrap_or("");
            *counts.entry(st.to_string()).or_insert(0) += 1;

            let mut lgb = LabelList::new();
            lgb.push_opt("id", sh.id.as_deref());
            lgb.push_opt("name", sh.name.as_deref());
            lgb.push_opt("project_id", sh.project_id.as_deref());
            lgb.push_opt("share_proto", sh.protocol.as_deref());
            lgb.push_opt("share_type", sh.share_type_name.as_deref());
            lgb.push_opt("status", sh.status.as_deref());
            lgb.push_opt("access_rules_status", sh.access_rules_status.as_deref());
            lgb.push_opt("host", sh.host.as_deref());
            lgb.push_opt("availability_zone", sh.availability_zone.as_deref());
            w.add("share_gb", &lgb, sh.size_gb);

            let mut lst = LabelList::new();
            lst.push_opt("id", sh.id.as_deref());
            lst.push_opt("name", sh.name.as_deref());
            lst.push_opt("project_id", sh.project_id.as_deref());
            lst.push_opt("share_proto", sh.protocol.as_deref());
            lst.push_opt("share_type", sh.share_type_name.as_deref());
            lst.push_opt("status", sh.status.as_deref());
            lst.push_opt("access_rules_status", sh.access_rules_status.as_deref());
            lst.push_opt("host", sh.host.as_deref());
            lst.push_opt_f64("size", sh.size_gb);
            w.add(
                "share_status",
                &lst,
                Some(share_status_code(sh.status.as_deref())),
            );
        }
        for (status, count) in counts {
            let mut l = LabelList::new();
            l.push_str("status", &status);
            w.add("share_status_counter", &l, Some(count as f64));
        }
    }

    for svc in inv.services.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("hostname", svc.host.as_deref());
        l.push_opt("service", svc.binary.as_deref());
        l.push_opt("zone", svc.zone.as_deref());
        l.push_opt("state", svc.state.as_deref());
        l.push_str(
            "adminState",
            if svc.is_disabled {
                "disabled"
            } else {
                "enabled"
            },
        );
        w.add(
            "agent_state",
            &l,
            Some(if svc.state.as_deref() == Some("up") {
                1.0
            } else {
                0.0
            }),
        );
    }
}

pub(super) fn write_dns(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackDnsInventory) {
    if let Some(ref zones) = inv.zones {
        w.add("zones", &LabelList::new(), Some(zones.len() as f64));
        for z in zones {
            let mut l = LabelList::new();
            l.push_opt("id", z.id.as_deref());
            l.push_opt("name", z.name.as_deref());
            l.push_opt("status", z.status.as_deref());
            l.push_opt("tenant_id", z.project_id.as_deref());
            l.push_opt("type", z.zone_type.as_deref());
            l.push_opt("action", z.action.as_deref());
            w.add(
                "zone_status",
                &l,
                Some(dns_status_code(z.status.as_deref())),
            );
        }
    }

    let mut held_by: BTreeMap<String, (Option<String>, Option<String>, usize)> = BTreeMap::new();
    for rs in inv.recordsets.as_deref().unwrap_or(&[]) {
        let zid = rs.zone_id.clone().unwrap_or_default();
        let entry = held_by
            .entry(zid)
            .or_insert_with(|| (rs.zone_name.clone(), rs.project_id.clone(), 0));
        entry.2 += 1;

        let mut l = LabelList::new();
        l.push_opt("id", rs.id.as_deref());
        l.push_opt("name", rs.name.as_deref());
        l.push_opt("status", rs.status.as_deref());
        l.push_opt("type", rs.record_type.as_deref());
        l.push_opt("zone_id", rs.zone_id.as_deref());
        l.push_opt("zone_name", rs.zone_name.as_deref());
        w.add(
            "recordsets_status",
            &l,
            Some(dns_status_code(rs.status.as_deref())),
        );
    }
    for (zone_id, (zone_name, project_id, count)) in held_by {
        let mut l = LabelList::new();
        l.push_opt("tenant_id", project_id.as_deref());
        l.push_str("zone_id", &zone_id);
        l.push_opt("zone_name", zone_name.as_deref());
        w.add("recordsets", &l, Some(count as f64));
    }

    for svc in inv.services.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("hostname", svc.host.as_deref());
        l.push_opt("service", svc.name.as_deref());
        l.push_opt("state", svc.status.as_deref());
        l.push_str("adminState", "enabled");
        w.add(
            "agent_state",
            &l,
            Some(if svc.status.as_deref() == Some("UP") {
                1.0
            } else {
                0.0
            }),
        );
    }
}

pub(super) fn write_swift_recon(w: &mut SeriesWriter<'_, '_>, servers: &[SwiftReconServerRecord]) {
    w.add(
        "recon_servers",
        &LabelList::new(),
        Some(servers.len() as f64),
    );
    if servers.is_empty() {
        return;
    }

    let answering: Vec<&SwiftReconServerRecord> =
        servers.iter().filter(|s| s.is_answering).collect();
    let mut oldest: Option<f64> = None;

    for server in servers {
        let mut la = LabelList::new();
        la.push_str("address", &server.address);
        w.add(
            "recon_up",
            &la,
            Some(if server.is_answering { 1.0 } else { 0.0 }),
        );
        for rep in &server.replication {
            let mut lr = LabelList::new();
            lr.push_str("address", &server.address);
            lr.push_str("ring", &rep.ring);
            w.add("recon_replication_age_seconds", &lr, rep.age_seconds);
            w.add("recon_replication_failures", &lr, rep.failures);
            if let Some(age) = rep.age_seconds {
                oldest = Some(oldest.map_or(age, |prev| prev.max(age)));
            }
        }
        w.add("recon_unmounted_drives", &la, server.unmounted_drives);
    }

    let mut checksums: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for server in &answering {
        for (ring, md5) in &server.ring_checksums {
            checksums
                .entry(ring.as_str())
                .or_default()
                .insert(md5.as_str());
        }
    }
    let mut differing = 0usize;
    for (ring, set) in checksums {
        let differs = set.len() > 1;
        if differs {
            differing += 1;
        }
        let mut l = LabelList::new();
        l.push_str("ring", ring);
        w.add(
            "recon_rings_differ",
            &l,
            Some(if differs { 1.0 } else { 0.0 }),
        );
    }
    w.add(
        "recon_servers_not_answering",
        &LabelList::new(),
        Some((servers.len() - answering.len()) as f64),
    );
    w.add(
        "recon_rings_differing",
        &LabelList::new(),
        Some(differing as f64),
    );
    w.add(
        "recon_oldest_replication_seconds",
        &LabelList::new(),
        oldest,
    );
}

pub(super) fn write_object_store(
    w: &mut SeriesWriter<'_, '_>,
    inv: &OpenStackObjectStoreInventory,
) {
    write_swift_recon(w, inv.recon_servers.as_deref().unwrap_or(&[]));
    for c in inv.containers.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("container_name", c.name.as_deref());
        l.push_opt("tenant_id", c.project_id.as_deref());
        w.add("bytes", &l, c.bytes);
        w.add("objects", &l, c.objects);
    }
}

pub(super) fn write_metric(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackMetricInventory) {
    let Some(ref st) = inv.status else {
        return;
    };
    w.add(
        "status_measures_to_process",
        &LabelList::new(),
        st.measures_to_process,
    );
    w.add(
        "status_metric_having_measures_to_process",
        &LabelList::new(),
        st.metrics_with_measures,
    );
    w.add(
        "status_metricd_processors",
        &LabelList::new(),
        st.processors.map(|p| p as f64),
    );
}

pub(super) fn write_key_manager(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackKeyManagerInventory) {
    w.add(
        "secrets",
        &LabelList::new(),
        inv.secret_count.map(|n| n as f64),
    );
    w.add(
        "orders",
        &LabelList::new(),
        inv.order_count.map(|n| n as f64),
    );
    w.add(
        "containers",
        &LabelList::new(),
        inv.container_count.map(|n| n as f64),
    );
}

pub(super) fn write_database(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackDatabaseInventory) {
    let Some(ref instances) = inv.instances else {
        return;
    };
    w.add(
        "total_instances",
        &LabelList::new(),
        Some(instances.len() as f64),
    );
    for inst in instances {
        let mut shared = LabelList::new();
        shared.push_opt("id", inst.id.as_deref());
        shared.push_opt("name", inst.name.as_deref());
        shared.push_opt("tenant_id", inst.project_id.as_deref());
        shared.push_opt("status", inst.status.as_deref());
        shared.push_opt("region", inst.region_name.as_deref());
        shared.push_opt("datastore_type", inst.datastore_type.as_deref());
        shared.push_opt("datastore_version", inst.datastore_version.as_deref());
        shared.push_opt("health_status", inst.health_status.as_deref());

        let mut lst = LabelList(shared.0.clone());
        lst.push_str(
            "fault_message",
            &to_bound(inst.fault_message.as_deref().unwrap_or("")),
        );
        lst.push_str(
            "task_description",
            &to_bound(inst.task_description.as_deref().unwrap_or("")),
        );
        w.add(
            "instance_status",
            &lst,
            Some(database_status_code(inst.status.as_deref())),
        );
        w.add("instance_volume_size_gb", &shared, inst.volume_size_gb);
        w.add(
            "instance_volume_used_gb",
            &shared,
            Some(inst.volume_used_gb.unwrap_or(0.0)),
        );
    }
}

/// What CloudKitty rated. One that several regions share says so (`regions`), for OneUptime to
/// count it once, whatever region it was read for before.
pub(super) fn write_rating(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackRatingInventory) {
    let regions = inv.regions.join(",");
    for r in inv.rated.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_str("project_id", &r.project_id);
        l.push_str("period", &r.period);
        if inv.regions.len() > 1 {
            l.push_str("regions", &regions);
        }
        w.add("rated", &l, Some(r.rate));
    }
}
