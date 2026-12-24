//! OpenStack storage, orchestration, load-balancer, DNS, object-store, and rating collectors.

use super::*;

// =========================================================================
// 5. Volume (Cinder)
// =========================================================================

pub const CINDER_MICROVERSION: &str = "3.50";

pub(super) fn read_cinder_quota_num(val: Option<&Value>, key: &str) -> Option<f64> {
    match val? {
        Value::Number(n) if key == "limit" => n.as_f64().filter(|f| f.is_finite()),
        Value::Object(obj) => obj
            .get(key)
            .and_then(Value::as_f64)
            .filter(|f| f.is_finite()),
        _ => None,
    }
}

pub(super) fn to_cinder_limits(
    project: &OpenStackProjectRef,
    body: &Map<String, Value>,
) -> CinderLimitsRecord {
    let qs = body.get("quota_set").and_then(Value::as_object);
    let mut type_quota_gb = BTreeMap::new();
    if let Some(map) = qs {
        for (k, v) in map {
            if let Some(vol_type) = k.strip_prefix("gigabytes_") {
                if let Some(limit) = read_cinder_quota_num(Some(v), "limit") {
                    type_quota_gb.insert(vol_type.to_string(), limit);
                }
            }
        }
    }
    CinderLimitsRecord {
        project_id: project.id.clone(),
        project_name: project.name.clone(),
        volume_max_gb: read_cinder_quota_num(qs.and_then(|m| m.get("gigabytes")), "limit"),
        volume_used_gb: read_cinder_quota_num(qs.and_then(|m| m.get("gigabytes")), "in_use"),
        backup_max_gb: read_cinder_quota_num(qs.and_then(|m| m.get("backup_gigabytes")), "limit"),
        backup_used_gb: read_cinder_quota_num(qs.and_then(|m| m.get("backup_gigabytes")), "in_use"),
        type_quota_gb,
    }
}

pub async fn collect_volume(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackVolumeInventory,
) {
    let run = &ctx.run;
    let client = &run.client;
    client.set_header(
        "OpenStack-API-Version",
        format!("volume {CINDER_MICROVERSION}"),
    );

    if let Some(services) = run
        .read(OpenStackReadSpec::inventory("services"), || {
            client.list(OpenStackListOptions {
                read: "services".to_string(),
                path: "/os-services".to_string(),
                key: "services".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.services = Some(services.items.iter().map(to_cinder_service).collect());
    }

    if let Some(pools) = run
        .read(OpenStackReadSpec::inventory("pools"), || {
            client.list(OpenStackListOptions {
                read: "pools".to_string(),
                path: "/scheduler-stats/get_pools".to_string(),
                key: "pools".to_string(),
                paging: OpenStackPaging::None,
                query: vec![("detail".to_string(), OpenStackQueryValue::str("true"))],
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.pools = Some(pools.items.iter().map(to_cinder_pool).collect());
    }

    if let Some(vols) = run
        .read(OpenStackReadSpec::inventory("volumes"), || {
            client.list(OpenStackListOptions {
                read: "volumes".to_string(),
                path: "/volumes/detail".to_string(),
                key: "volumes".to_string(),
                paging: OpenStackPaging::Links,
                query: vec![("all_tenants".to_string(), OpenStackQueryValue::str("1"))],
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.volumes = Some(vols.items.iter().map(to_cinder_volume).collect());
    }

    if let Some(snaps) = run
        .read(OpenStackReadSpec::inventory("snapshots"), || {
            client.list(OpenStackListOptions {
                read: "snapshots".to_string(),
                path: "/snapshots/detail".to_string(),
                key: "snapshots".to_string(),
                paging: OpenStackPaging::Links,
                query: vec![("all_tenants".to_string(), OpenStackQueryValue::str("1"))],
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.snapshots = Some(snaps.items.iter().map(to_cinder_snapshot).collect());
    }

    if let Some(backups) = run
        .read(OpenStackReadSpec::metric("backups"), || {
            client.list(OpenStackListOptions {
                read: "backups".to_string(),
                path: "/backups/detail".to_string(),
                key: "backups".to_string(),
                paging: OpenStackPaging::Links,
                query: vec![("all_tenants".to_string(), OpenStackQueryValue::str("1"))],
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.backups = Some(backups.items.iter().map(to_cinder_backup).collect());
    }

    if ctx.options.collect_project_limits {
        if let Some(projects) = (ctx.get_projects)().await {
            let turns = OpenStackReadTurns::<CinderLimitsRecord>::new(
                Arc::clone(&ctx.memory),
                format!("{}/{}/cinder-limits", ctx.memory_key, run.region_name),
                client.now(),
            );
            let _ = run
                .read(OpenStackReadSpec::metric("project limits"), || async {
                    turns
                        .read(
                            &projects,
                            OPENSTACK_PROJECT_LIMIT_READS_PER_COLLECTION,
                            |p| p.id.clone(),
                            |project| async move {
                                let ans = client
                                    .get(OpenStackGetOptions {
                                        read: "a project's limits".to_string(),
                                        path: Some(format!(
                                            "/os-quota-sets/{}",
                                            encode_uri_component(&project.id)
                                        )),
                                        query: vec![(
                                            "usage".to_string(),
                                            OpenStackQueryValue::str("True"),
                                        )],
                                        ..Default::default()
                                    })
                                    .await?;
                                Ok(to_cinder_limits(&project, &ans.body))
                            },
                        )
                        .await
                })
                .await;
            inventory.limits = Some(turns.get_records(&projects, |p| p.id.clone()));
        }
    }
}

// =========================================================================
// 6. Image (Glance)
// =========================================================================

pub async fn collect_image(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackImageInventory,
) {
    let run = &ctx.run;
    if let Some(images) = run
        .read(OpenStackReadSpec::inventory("images"), || {
            run.client.list(OpenStackListOptions {
                read: "images".to_string(),
                path: "/images".to_string(),
                key: "images".to_string(),
                paging: OpenStackPaging::Next,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.images = Some(images.items.iter().map(to_glance_image).collect());
    }
}

// =========================================================================
// 7. Bare Metal (Ironic)
// =========================================================================

pub const IRONIC_MICROVERSION: &str = "1.65";
pub const IRONIC_NODE_FIELDS: [&str; 22] = [
    "uuid",
    "name",
    "provision_state",
    "power_state",
    "target_provision_state",
    "target_power_state",
    "maintenance",
    "maintenance_reason",
    "fault",
    "last_error",
    "resource_class",
    "driver",
    "instance_uuid",
    "owner",
    "lessee",
    "conductor",
    "conductor_group",
    "retired",
    "retired_reason",
    "console_enabled",
    "provision_updated_at",
    "updated_at",
];

pub async fn collect_bare_metal(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackBareMetalInventory,
) {
    let run = &ctx.run;
    let client = &run.client;
    client.set_header("X-OpenStack-Ironic-API-Version", IRONIC_MICROVERSION);

    if let Some(nodes) = run
        .read(OpenStackReadSpec::inventory("nodes"), || {
            client.list(OpenStackListOptions {
                read: "nodes".to_string(),
                path: "/v1/nodes".to_string(),
                key: "nodes".to_string(),
                paging: OpenStackPaging::Next,
                query: vec![(
                    "fields".to_string(),
                    OpenStackQueryValue::str(IRONIC_NODE_FIELDS.join(",")),
                )],
                id_field: Some("uuid".to_string()),
                url: None,
            })
        })
        .await
    {
        inventory.nodes = Some(nodes.items.iter().map(to_ironic_node).collect());
    }

    if let Some(conductors) = run
        .read(
            OpenStackReadSpec::inventory("conductors").quiet_when_refused(),
            || {
                client.list(OpenStackListOptions {
                    read: "conductors".to_string(),
                    path: "/v1/conductors".to_string(),
                    key: "conductors".to_string(),
                    paging: OpenStackPaging::Next,
                    query: Vec::new(),
                    id_field: Some("hostname".to_string()),
                    url: None,
                })
            },
        )
        .await
    {
        inventory.conductors = Some(conductors.items.iter().map(to_ironic_conductor).collect());
    }
}

// =========================================================================
// 8. Orchestration (Heat)
// =========================================================================

pub const HEAT_STACK_READS_PER_COLLECTION: usize = 25;
pub(super) const STACK_RESOURCES_REMEMBERED_FOR_IN_MS: i64 = 24 * 60 * 60_000;

pub async fn collect_orchestration(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackOrchestrationInventory,
) {
    let run = &ctx.run;
    let client = &run.client;

    if let Some(stacks) = run
        .read(OpenStackReadSpec::inventory("stacks"), || {
            client.list(OpenStackListOptions {
                read: "stacks".to_string(),
                path: "/stacks".to_string(),
                key: "stacks".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        let mut records: Vec<HeatStackRecord> = stacks.items.iter().map(to_heat_stack).collect();
        let key = format!(
            "{}/{}/heat-stack-resources",
            ctx.memory_key, run.region_name
        );
        let now = client.now();
        let known = ctx
            .memory
            .recall::<HashMap<String, HeatStackResources>>(
                &key,
                STACK_RESOURCES_REMEMBERED_FOR_IN_MS,
                now,
            )
            .unwrap_or_default();
        let mut held: HashMap<String, HeatStackResources> = HashMap::new();
        let mut reads_left = HEAT_STACK_READS_PER_COLLECTION;
        let mut can_read = true;

        for stack in &mut records {
            let (Some(ref id), Some(ref name)) = (&stack.id, &stack.name) else {
                continue;
            };
            let mut resources = known.get(id).cloned();
            if can_read
                && reads_left > 0
                && resources.as_ref().map(|r| &r.status) != Some(&stack.status)
            {
                reads_left -= 1;
                let path = format!(
                    "/stacks/{}/{}/resources",
                    encode_uri_component(name),
                    encode_uri_component(id)
                );
                if let Some(ans) = run
                    .read(
                        OpenStackReadSpec::metric("stack resources").quiet_when_refused(),
                        || {
                            client.get(OpenStackGetOptions {
                                read: "stack resources".to_string(),
                                path: Some(path.clone()),
                                query: vec![(
                                    "nested_depth".to_string(),
                                    OpenStackQueryValue::str("2"),
                                )],
                                ..Default::default()
                            })
                        },
                    )
                    .await
                {
                    let arr = ans
                        .body
                        .get("resources")
                        .and_then(Value::as_array)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    resources = Some(to_heat_stack_resources(stack.status.clone(), arr));
                } else {
                    can_read = false;
                }
            }
            if let Some(res) = resources {
                held.insert(id.clone(), res.clone());
                stack.resources = Some(res);
            }
        }
        ctx.memory.remember(key, held, now);
        inventory.stacks = Some(records);
    }

    if let Some(engines) = run
        .read(
            OpenStackReadSpec::metric("services").quiet_when_refused(),
            || {
                client.list(OpenStackListOptions {
                    read: "services".to_string(),
                    path: "/services".to_string(),
                    key: "services".to_string(),
                    paging: OpenStackPaging::None,
                    query: Vec::new(),
                    id_field: None,
                    url: None,
                })
            },
        )
        .await
    {
        inventory.engines = Some(engines.items.iter().map(to_heat_engine).collect());
    }
}

// =========================================================================
// 9. Container Infra (Magnum)
// =========================================================================

pub const MAGNUM_CLUSTER_READS_PER_COLLECTION: usize = 25;
pub(super) const CLUSTER_DETAILS_REMEMBERED_FOR_IN_MS: i64 = 24 * 60 * 60_000;

pub async fn collect_container_infra(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackContainerInfraInventory,
) {
    let run = &ctx.run;
    let client = &run.client;
    client.set_header("OpenStack-API-Version", "container-infra latest");

    if let Some(clusters) = run
        .read(OpenStackReadSpec::inventory("clusters"), || {
            client.list(OpenStackListOptions {
                read: "clusters".to_string(),
                path: "/clusters".to_string(),
                key: "clusters".to_string(),
                paging: OpenStackPaging::Next,
                query: Vec::new(),
                id_field: Some("uuid".to_string()),
                url: None,
            })
        })
        .await
    {
        let mut records: Vec<MagnumClusterRecord> =
            clusters.items.iter().map(to_magnum_cluster).collect();

        if !records.is_empty() {
            let key = format!("{}/{}/magnum-clusters", ctx.memory_key, run.region_name);
            let now = client.now();
            let known = ctx
                .memory
                .recall::<HashMap<String, MagnumClusterDetails>>(
                    &key,
                    CLUSTER_DETAILS_REMEMBERED_FOR_IN_MS,
                    now,
                )
                .unwrap_or_default();
            let mut held: HashMap<String, MagnumClusterDetails> = HashMap::new();
            let mut reads_left = MAGNUM_CLUSTER_READS_PER_COLLECTION;
            let mut can_read = true;

            for cluster in &mut records {
                let Some(uuid) = cluster.uuid.as_ref().filter(|u| !u.is_empty()) else {
                    continue;
                };
                let mut details = known.get(uuid).cloned();
                if can_read
                    && reads_left > 0
                    && details.as_ref().map(|d| &d.status) != Some(&cluster.status)
                {
                    reads_left -= 1;
                    let path = format!("/clusters/{}", encode_uri_component(uuid));
                    if let Some(ans) = run
                        .read(
                            OpenStackReadSpec::metric("cluster").quiet_when_refused(),
                            || {
                                client.get(OpenStackGetOptions {
                                    read: "cluster".to_string(),
                                    path: Some(path.clone()),
                                    ..Default::default()
                                })
                            },
                        )
                        .await
                    {
                        details = Some(to_magnum_cluster_details(&ans.body));
                    } else {
                        can_read = false;
                    }
                }
                if let Some(det) = details {
                    held.insert(uuid.clone(), det.clone());
                    cluster.project_id = det.project_id;
                    cluster.status_reason = det.status_reason;
                    cluster.coe_version = det.coe_version;
                    cluster.api_address = det.api_address;
                }
            }
            ctx.memory.remember(key, held, now);

            if let Some(templates) = run
                .read(
                    OpenStackReadSpec::metric("cluster templates").quiet_when_refused(),
                    || {
                        client.list(OpenStackListOptions {
                            read: "cluster templates".to_string(),
                            path: "/clustertemplates".to_string(),
                            key: "clustertemplates".to_string(),
                            paging: OpenStackPaging::Next,
                            query: Vec::new(),
                            id_field: Some("uuid".to_string()),
                            url: None,
                        })
                    },
                )
                .await
            {
                let mut names: HashMap<String, String> = HashMap::new();
                for tpl in &templates.items {
                    if let (Some(u), Some(n)) = (
                        tpl.get("uuid").and_then(Value::as_str),
                        tpl.get("name").and_then(Value::as_str),
                    ) {
                        names.insert(u.to_string(), n.to_string());
                    }
                }
                for cluster in &mut records {
                    if let Some(ref tid) = cluster.cluster_template_id {
                        cluster.cluster_template_name = names.get(tid).cloned();
                    }
                }
            }
        }

        inventory.clusters = Some(records);
    }

    if let Some(conductors) = run
        .read(
            OpenStackReadSpec::metric("services").quiet_when_refused(),
            || {
                client.list(OpenStackListOptions {
                    read: "services".to_string(),
                    path: "/mservices".to_string(),
                    key: "mservices".to_string(),
                    paging: OpenStackPaging::None,
                    query: Vec::new(),
                    id_field: None,
                    url: None,
                })
            },
        )
        .await
    {
        inventory.conductors = Some(conductors.items.iter().map(to_magnum_conductor).collect());
    }
}

// =========================================================================
// 10. Shared File Systems (Manila)
// =========================================================================

pub async fn collect_shared_file_systems(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackSharedFileSystemsInventory,
) {
    let run = &ctx.run;
    let client = &run.client;
    client.set_header("X-OpenStack-Manila-API-Version", "2.65");

    if let Some(shares) = run
        .read(OpenStackReadSpec::inventory("shares"), || {
            client.list(OpenStackListOptions {
                read: "shares".to_string(),
                path: "/shares/detail".to_string(),
                key: "shares".to_string(),
                paging: OpenStackPaging::Offset,
                query: vec![("all_tenants".to_string(), OpenStackQueryValue::str("1"))],
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.shares = Some(shares.items.iter().map(to_manila_share).collect());
    }

    if let Some(services) = run
        .read(
            OpenStackReadSpec::metric("services").quiet_when_refused(),
            || {
                client.list(OpenStackListOptions {
                    read: "services".to_string(),
                    path: "/services".to_string(),
                    key: "services".to_string(),
                    paging: OpenStackPaging::None,
                    query: Vec::new(),
                    id_field: None,
                    url: None,
                })
            },
        )
        .await
    {
        inventory.services = Some(services.items.iter().map(to_manila_service).collect());
    }
}

// =========================================================================
// 11. Load Balancer (Octavia)
// =========================================================================

pub const OCTAVIA_MEMBER_READS_PER_COLLECTION: usize = 25;
pub const OCTAVIA_STATS_READS_PER_COLLECTION: usize = 50;
pub const OCTAVIA_STATS_REMEMBERED_FOR_IN_MS: i64 = 30 * 60_000;
pub(super) const OCTAVIA_MEMBERS_REMEMBERED_FOR_IN_MS: i64 = 24 * 60 * 60_000;

#[derive(Debug, Clone)]
pub(super) struct RememberedMembers {
    read_at: i64,
    members: Vec<OctaviaMemberRecord>,
}

#[derive(Debug, Clone)]
pub(super) struct RememberedStats {
    read_at: i64,
    stats: OctaviaStats,
}

pub(super) fn rate_diff(now: Option<f64>, before: Option<f64>, seconds: f64) -> Option<f64> {
    let (n, b) = (now?, before?);
    if n < b || seconds <= 0.0 {
        return None;
    }
    Some((n - b) / seconds)
}

pub(super) fn compute_octavia_rates(
    scope: OctaviaRateScope,
    id: String,
    name: Option<String>,
    load_balancer_id: Option<String>,
    now_reading: &RememberedStats,
    before: Option<&RememberedStats>,
) -> OctaviaRates {
    let comparable = before.filter(|b| {
        let diff = now_reading.read_at - b.read_at;
        diff > 0 && diff <= OCTAVIA_STATS_REMEMBERED_FOR_IN_MS
    });
    let seconds = comparable
        .map(|b| (now_reading.read_at - b.read_at) as f64 / 1000.0)
        .unwrap_or(0.0);
    let prev = comparable.map(|b| &b.stats);
    OctaviaRates {
        scope,
        id,
        name,
        load_balancer_id,
        active_connections: now_reading.stats.active_connections,
        connections_per_second: prev.and_then(|p| {
            rate_diff(
                now_reading.stats.total_connections,
                p.total_connections,
                seconds,
            )
        }),
        bytes_in_per_second: prev
            .and_then(|p| rate_diff(now_reading.stats.bytes_in, p.bytes_in, seconds)),
        bytes_out_per_second: prev
            .and_then(|p| rate_diff(now_reading.stats.bytes_out, p.bytes_out, seconds)),
        request_errors_per_second: prev
            .and_then(|p| rate_diff(now_reading.stats.request_errors, p.request_errors, seconds)),
    }
}

pub async fn collect_load_balancer(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackLoadBalancerInventory,
) {
    let run = &ctx.run;
    let client = &run.client;

    if let Some(lbs) = run
        .read(OpenStackReadSpec::inventory("load balancers"), || {
            client.list(OpenStackListOptions {
                read: "load balancers".to_string(),
                path: "/v2/lbaas/loadbalancers".to_string(),
                key: "loadbalancers".to_string(),
                paging: OpenStackPaging::Links,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.load_balancers = Some(lbs.items.iter().map(to_octavia_load_balancer).collect());
    }

    if let Some(pools) = run
        .read(OpenStackReadSpec::metric("pools"), || {
            client.list(OpenStackListOptions {
                read: "pools".to_string(),
                path: "/v2/lbaas/pools".to_string(),
                key: "pools".to_string(),
                paging: OpenStackPaging::Links,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.pools = Some(pools.items.iter().map(to_octavia_pool).collect());
    }

    if let Some(listeners) = run
        .read(OpenStackReadSpec::metric("listeners"), || {
            client.list(OpenStackListOptions {
                read: "listeners".to_string(),
                path: "/v2/lbaas/listeners".to_string(),
                key: "listeners".to_string(),
                paging: OpenStackPaging::Links,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.listeners = Some(listeners.items.iter().map(to_octavia_listener).collect());
    }

    if let Some(amphorae) = run
        .read(
            OpenStackReadSpec::metric("amphorae").quiet_when_refused(),
            || {
                client.list(OpenStackListOptions {
                    read: "amphorae".to_string(),
                    path: "/v2/octavia/amphorae".to_string(),
                    key: "amphorae".to_string(),
                    paging: OpenStackPaging::Links,
                    query: Vec::new(),
                    id_field: None,
                    url: None,
                })
            },
        )
        .await
    {
        inventory.amphorae = Some(amphorae.items.iter().map(to_octavia_amphora).collect());
    }

    if let Some(ref pools) = inventory.pools {
        let key = format!("{}/{}/octavia-members", ctx.memory_key, run.region_name);
        let now = client.now();
        let known = ctx
            .memory
            .recall::<HashMap<String, RememberedMembers>>(
                &key,
                OCTAVIA_MEMBERS_REMEMBERED_FOR_IN_MS,
                now,
            )
            .unwrap_or_default();
        let mut held: HashMap<String, RememberedMembers> = HashMap::new();
        let mut reads_left = OCTAVIA_MEMBER_READS_PER_COLLECTION;
        let mut members: Vec<OctaviaMemberRecord> = Vec::new();

        let mut in_turn: Vec<&OctaviaPoolRecord> =
            pools.iter().filter(|p| p.id.is_some()).collect();
        in_turn.sort_by_key(|p| {
            p.id.as_deref()
                .and_then(|id| known.get(id))
                .map_or(-1, |r| r.read_at)
        });

        for pool in in_turn {
            let Some(ref pool_id) = pool.id else {
                continue;
            };
            let mut remembered = known.get(pool_id).cloned();
            if reads_left > 0 {
                reads_left -= 1;
                let path = format!("/v2/lbaas/pools/{}/members", encode_uri_component(pool_id));
                if let Some(ans) = run
                    .read(
                        OpenStackReadSpec::metric("pool members").quiet_when_refused(),
                        || {
                            client.list(OpenStackListOptions {
                                read: "pool members".to_string(),
                                path: path.clone(),
                                key: "members".to_string(),
                                paging: OpenStackPaging::Links,
                                query: Vec::new(),
                                id_field: None,
                                url: None,
                            })
                        },
                    )
                    .await
                {
                    remembered = Some(RememberedMembers {
                        read_at: now,
                        members: ans
                            .items
                            .iter()
                            .map(|item| to_octavia_member(item, pool_id))
                            .collect(),
                    });
                }
            }
            if let Some(rem) = remembered {
                members.extend(rem.members.clone());
                held.insert(pool_id.clone(), rem);
            }
        }
        ctx.memory.remember(key, held, now);
        inventory.members = Some(members);
    }

    if let Some(lbs) = inventory.load_balancers.clone() {
        let listeners = inventory.listeners.clone().unwrap_or_default();
        collect_octavia_traffic(ctx, &lbs, &listeners, inventory).await;
    }
}

pub(super) async fn collect_octavia_traffic(
    ctx: &OpenStackCollectorContext,
    balancers: &[OctaviaLoadBalancerRecord],
    listeners: &[OctaviaListenerRecord],
    inventory: &mut OpenStackLoadBalancerInventory,
) {
    let run = &ctx.run;
    let client = &run.client;
    let key = format!("{}/{}/octavia-stats", ctx.memory_key, run.region_name);
    let now = client.now();
    let known = ctx
        .memory
        .recall::<HashMap<String, RememberedStats>>(&key, OCTAVIA_STATS_REMEMBERED_FOR_IN_MS, now)
        .unwrap_or_default();
    let mut held: HashMap<String, RememberedStats> = HashMap::new();
    let mut rates: Vec<OctaviaRates> = Vec::new();
    let mut reads_left = OCTAVIA_STATS_READS_PER_COLLECTION;

    let active: HashSet<&str> = balancers
        .iter()
        .filter(|lb| lb.provisioning_status.as_deref() == Some("ACTIVE"))
        .filter_map(|lb| lb.id.as_deref())
        .collect();

    struct StatsTarget {
        memory_id: String,
        scope: OctaviaRateScope,
        id: String,
        name: Option<String>,
        load_balancer_id: Option<String>,
        path: String,
    }

    let mut targets: Vec<StatsTarget> = Vec::new();
    for lb in balancers {
        let Some(ref id) = lb.id else {
            continue;
        };
        if active.contains(id.as_str()) {
            targets.push(StatsTarget {
                memory_id: format!("loadbalancer/{id}"),
                scope: OctaviaRateScope::LoadBalancer,
                id: id.clone(),
                name: lb.name.clone(),
                load_balancer_id: Some(id.clone()),
                path: format!("/v2/lbaas/loadbalancers/{}/stats", encode_uri_component(id)),
            });
        }
    }
    for listener in listeners {
        let Some(ref id) = listener.id else {
            continue;
        };
        if listener
            .load_balancer_id
            .as_deref()
            .is_some_and(|lbid| active.contains(lbid))
        {
            targets.push(StatsTarget {
                memory_id: format!("listener/{id}"),
                scope: OctaviaRateScope::Listener,
                id: id.clone(),
                name: listener.name.clone(),
                load_balancer_id: listener.load_balancer_id.clone(),
                path: format!("/v2/lbaas/listeners/{}/stats", encode_uri_component(id)),
            });
        }
    }
    targets.sort_by_key(|t| known.get(&t.memory_id).map_or(-1, |r| r.read_at));

    for target in targets {
        if let Some(prev) = known.get(&target.memory_id) {
            held.insert(target.memory_id.clone(), prev.clone());
        }
        if reads_left == 0 {
            continue;
        }
        reads_left -= 1;
        let path = target.path.clone();
        let Some(ans) = run
            .read(
                OpenStackReadSpec::metric("traffic").quiet_when_refused(),
                || {
                    client.get(OpenStackGetOptions {
                        read: "traffic".to_string(),
                        path: Some(path.clone()),
                        ..Default::default()
                    })
                },
            )
            .await
        else {
            continue;
        };
        let reading = RememberedStats {
            read_at: client.now(),
            stats: to_octavia_stats(&ans.body),
        };
        rates.push(compute_octavia_rates(
            target.scope,
            target.id,
            target.name,
            target.load_balancer_id,
            &reading,
            known.get(&target.memory_id),
        ));
        held.insert(target.memory_id, reading);
    }

    ctx.memory.remember(key, held, now);
    inventory.rates = Some(rates);
}

// =========================================================================
// 12. Database (Trove)
// =========================================================================

pub async fn collect_database(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackDatabaseInventory,
) {
    let run = &ctx.run;
    if let Some(insts) = run
        .read(OpenStackReadSpec::inventory("instances"), || {
            run.client.list(OpenStackListOptions {
                read: "instances".to_string(),
                path: "/mgmt/instances".to_string(),
                key: "instances".to_string(),
                paging: OpenStackPaging::BodyLinks,
                query: vec![
                    (
                        "include_clustered".to_string(),
                        OpenStackQueryValue::str("False"),
                    ),
                    ("deleted".to_string(), OpenStackQueryValue::str("False")),
                ],
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.instances = Some(insts.items.iter().map(to_trove_instance).collect());
    }
}

// =========================================================================
// 13. Metric (Gnocchi)
// =========================================================================

pub async fn collect_metric(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackMetricInventory,
) {
    let run = &ctx.run;
    if let Some(status) = run
        .read(OpenStackReadSpec::inventory("status"), || {
            run.client.get(OpenStackGetOptions {
                read: "status".to_string(),
                path: Some("/v1/status".to_string()),
                query: vec![("details".to_string(), OpenStackQueryValue::str("true"))],
                ..Default::default()
            })
        })
        .await
    {
        inventory.status = Some(to_gnocchi_status(&status.body));
    }
}

// =========================================================================
// 14. DNS (Designate)
// =========================================================================

pub(super) const MOST_ZONES_READ_FOR_RECORDSETS: usize = 50;

pub async fn collect_dns(ctx: &OpenStackCollectorContext, inventory: &mut OpenStackDnsInventory) {
    let run = &ctx.run;
    let client = &run.client;
    client.set_header("X-Auth-All-Projects", "true");

    let Some(zones_ans) = run
        .read(OpenStackReadSpec::inventory("zones"), || {
            client.list(OpenStackListOptions {
                read: "zones".to_string(),
                path: "/v2/zones".to_string(),
                key: "zones".to_string(),
                paging: OpenStackPaging::BodyLinks,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    else {
        return;
    };

    let zones: Vec<_> = zones_ans.items.iter().map(to_designate_zone).collect();
    let unsettled_ids: Vec<String> = zones
        .iter()
        .filter(|z| z.status.as_deref() != Some("ACTIVE"))
        .filter_map(|z| z.id.clone())
        .take(MOST_ZONES_READ_FOR_RECORDSETS)
        .collect();
    inventory.zones = Some(zones);

    let mut recordsets = Vec::new();
    for zid in unsettled_ids {
        let path = format!("/v2/zones/{}/recordsets", encode_uri_component(&zid));
        if let Some(ans) = run
            .read(
                OpenStackReadSpec::metric("recordsets of a zone that isn't ACTIVE")
                    .quiet_when_refused(),
                || {
                    client.list(OpenStackListOptions {
                        read: "recordsets of a zone that isn't ACTIVE".to_string(),
                        path: path.clone(),
                        key: "recordsets".to_string(),
                        paging: OpenStackPaging::BodyLinks,
                        query: Vec::new(),
                        id_field: None,
                        url: None,
                    })
                },
            )
            .await
        {
            recordsets.extend(ans.items.iter().map(to_designate_recordset));
        }
    }
    inventory.recordsets = Some(recordsets);

    if let Some(svcs) = run
        .read(
            OpenStackReadSpec::metric("services").quiet_when_refused(),
            || {
                client.list(OpenStackListOptions {
                    read: "services".to_string(),
                    path: "/v2/service_statuses".to_string(),
                    key: "service_statuses".to_string(),
                    paging: OpenStackPaging::None,
                    query: Vec::new(),
                    id_field: None,
                    url: None,
                })
            },
        )
        .await
    {
        inventory.services = Some(svcs.items.iter().map(to_designate_service_status).collect());
    }
}

// =========================================================================
// 15. Object Store (Swift + /recon)
// =========================================================================

pub(super) const RECON_REPLICATION_RINGS: [&str; 3] = ["account", "container", "object"];
pub(super) const MOST_OTHER_ACCOUNTS_READ: usize = 200;

pub fn to_swift_account_url(
    own_account_url: &str,
    own_project_id: &str,
    project_id: &str,
) -> Option<String> {
    own_account_url
        .strip_suffix(own_project_id)
        .map(|prefix| format!("{prefix}{project_id}"))
}

pub(super) async fn read_recon_server(
    ctx: &OpenStackCollectorContext,
    address: &str,
) -> SwiftReconServerRecord {
    let client = &ctx.run.client;
    let mut record = SwiftReconServerRecord {
        address: address.to_string(),
        is_answering: false,
        replication: Vec::new(),
        ring_checksums: BTreeMap::new(),
        unmounted_drives: None,
    };

    let ask = |path: String, bare_list_key: Option<String>| async move {
        client
            .get(OpenStackGetOptions {
                read: "recon".to_string(),
                url: Some(format!("http://{address}/recon/{path}")),
                without_token: true,
                bare_list_key,
                ..Default::default()
            })
            .await
            .ok()
            .map(|a| a.body)
    };

    let Some(rings) = ask("ringmd5".to_string(), None).await else {
        return record;
    };
    record.is_answering = true;

    for (file, checksum_val) in &rings {
        if let Some(checksum) = checksum_val.as_str() {
            record
                .ring_checksums
                .insert(to_swift_ring_name(file), checksum.to_string());
        }
    }

    let now_secs = client.now() as f64 / 1000.0;
    for ring in RECON_REPLICATION_RINGS {
        if let Some(body) = ask(format!("replication/{ring}"), None).await {
            record
                .replication
                .push(to_swift_recon_replication(ring, &body, now_secs));
        }
    }

    if let Some(unmounted) = ask("unmounted".to_string(), Some("drives".to_string())).await {
        record.unmounted_drives = unmounted
            .get("drives")
            .and_then(Value::as_array)
            .map(|a| a.len() as f64);
    }

    record
}

pub async fn collect_object_store(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackObjectStoreInventory,
) {
    let run = &ctx.run;
    let client = &run.client;

    let mut recon_servers = Vec::new();
    for address in &ctx.options.swift_recon_addresses {
        recon_servers.push(read_recon_server(ctx, address).await);
    }
    inventory.recon_servers = Some(recon_servers);

    let token = ctx.session.get_token();
    let own_project_id = token.project_id.clone();

    let Some(own) = run
        .read(OpenStackReadSpec::inventory("own account"), || {
            client.list(OpenStackListOptions {
                read: "own account".to_string(),
                path: String::new(),
                key: "containers".to_string(),
                paging: OpenStackPaging::BareList,
                query: vec![("format".to_string(), OpenStackQueryValue::str("json"))],
                id_field: Some("name".to_string()),
                url: None,
            })
        })
        .await
    else {
        return;
    };

    let mut containers: Vec<_> = own
        .items
        .iter()
        .map(|item| to_swift_container(item, own_project_id.clone()))
        .collect();

    let is_reseller_admin = token
        .role_names
        .iter()
        .any(|r| r.eq_ignore_ascii_case("reselleradmin"));

    if let Some(ref own_pid) = own_project_id {
        if is_reseller_admin {
            let projects = (ctx.get_projects)().await.unwrap_or_default();
            let others: Vec<OpenStackProjectRef> =
                projects.into_iter().filter(|p| p.id != *own_pid).collect();

            if others.len() > MOST_OTHER_ACCOUNTS_READ {
                run.push_warning(format!(
                    "Swift: read the containers of the first {MOST_OTHER_ACCOUNTS_READ} of {} other projects. The rest aren't listed.",
                    others.len()
                ));
            }

            for project in others.into_iter().take(MOST_OTHER_ACCOUNTS_READ) {
                let Some(url) = to_swift_account_url(&client.base_url, own_pid, &project.id) else {
                    break;
                };
                if let Some(ans) = run
                    .read(
                        OpenStackReadSpec::metric("another project's account").quiet_when_refused(),
                        || {
                            client.list(OpenStackListOptions {
                                read: "another project's account".to_string(),
                                path: String::new(),
                                key: "containers".to_string(),
                                paging: OpenStackPaging::BareList,
                                query: vec![(
                                    "format".to_string(),
                                    OpenStackQueryValue::str("json"),
                                )],
                                id_field: Some("name".to_string()),
                                url: Some(url.clone()),
                            })
                        },
                    )
                    .await
                {
                    containers.extend(
                        ans.items
                            .iter()
                            .map(|item| to_swift_container(item, Some(project.id.clone()))),
                    );
                }
            }
        }
    }

    inventory.containers = Some(containers);
}

// =========================================================================
// 16. Key Manager (Barbican)
// =========================================================================

pub(super) async fn barbican_count_of(
    ctx: &OpenStackCollectorContext,
    what: &str,
) -> Option<usize> {
    let run = &ctx.run;
    let spec = if what == "secrets" {
        OpenStackReadSpec::inventory(what)
    } else {
        OpenStackReadSpec::metric(what).quiet_when_refused()
    };
    let ans = run
        .read(spec, || {
            run.client.get(OpenStackGetOptions {
                read: what.to_string(),
                path: Some(format!("/v1/{what}")),
                query: vec![("limit".to_string(), OpenStackQueryValue::num(1))],
                ..Default::default()
            })
        })
        .await?;
    json_to_f64(ans.body.get("total")).map(|v| v.max(0.0) as usize)
}

pub async fn collect_key_manager(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackKeyManagerInventory,
) {
    inventory.secret_count = barbican_count_of(ctx, "secrets").await;
    inventory.order_count = barbican_count_of(ctx, "orders").await;
    inventory.container_count = barbican_count_of(ctx, "containers").await;
}

// =========================================================================
// 17. Rating (CloudKitty)
// =========================================================================

pub(super) async fn read_cloudkitty_v2(
    ctx: &OpenStackCollectorContext,
    period: &CloudKittyPeriod,
) -> Option<Vec<CloudKittyRow>> {
    let run = &ctx.run;
    let mut rows = Vec::new();
    for page in 0..OPENSTACK_CLOUDKITTY_MOST_PAGES {
        let offset = page * OPENSTACK_CLOUDKITTY_PAGE_SIZE;
        let ans = run
            .read(
                OpenStackReadSpec::metric("summary").quiet_when_refused(),
                || {
                    run.client.get(OpenStackGetOptions {
                        read: "summary".to_string(),
                        path: Some("/v2/summary".to_string()),
                        query: vec![
                            ("begin".to_string(), OpenStackQueryValue::str(&period.begin)),
                            ("end".to_string(), OpenStackQueryValue::str(&period.end)),
                            (
                                "groupby".to_string(),
                                OpenStackQueryValue::str("project_id"),
                            ),
                            (
                                "limit".to_string(),
                                OpenStackQueryValue::num(OPENSTACK_CLOUDKITTY_PAGE_SIZE),
                            ),
                            ("offset".to_string(), OpenStackQueryValue::num(offset)),
                        ],
                        ..Default::default()
                    })
                },
            )
            .await;
        let Some(ans) = ans else {
            return if page == 0 { None } else { Some(rows) };
        };
        let parsed = read_cloudkitty_summary(&ans.body);
        rows.extend(parsed.rows);
        if parsed
            .total
            .is_none_or(|t| (page + 1) * OPENSTACK_CLOUDKITTY_PAGE_SIZE >= t)
        {
            break;
        }
    }
    Some(rows)
}

pub(super) async fn read_cloudkitty_v1(
    ctx: &OpenStackCollectorContext,
    period: &CloudKittyPeriod,
) -> Option<Vec<CloudKittyRow>> {
    let run = &ctx.run;
    let ans = run
        .read(
            OpenStackReadSpec::metric("report").quiet_when_refused(),
            || {
                run.client.get(OpenStackGetOptions {
                    read: "report".to_string(),
                    path: Some("/v1/report/summary".to_string()),
                    query: vec![
                        ("begin".to_string(), OpenStackQueryValue::str(&period.begin)),
                        ("end".to_string(), OpenStackQueryValue::str(&period.end)),
                        ("groupby".to_string(), OpenStackQueryValue::str("tenant_id")),
                        ("all_tenants".to_string(), OpenStackQueryValue::str("true")),
                    ],
                    ..Default::default()
                })
            },
        )
        .await?;
    Some(read_cloudkitty_report(&ans.body).rows)
}

/// Whether CloudKitty answers, and what it rated the projects of `rated_for`: the regions it is
/// for. None where the collection asks it that for another region.
pub async fn collect_rating(
    ctx: &OpenStackCollectorContext,
    rated_for: Option<Vec<String>>,
    inventory: &mut OpenStackRatingInventory,
) {
    let run = &ctx.run;
    let client = &run.client;

    let version = run
        .read(OpenStackReadSpec::metric("versions"), || {
            client.get(OpenStackGetOptions {
                read: "versions".to_string(),
                path: Some("/".to_string()),
                accepts_multiple_choices: true,
                ..Default::default()
            })
        })
        .await;
    let (Some(_), Some(rated_for)) = (version, rated_for) else {
        return;
    };

    let now = client.now();
    let read_key = format!("{}/{}/rating-read", ctx.memory_key, client.base_url);
    let read_every_ms = (OPENSTACK_CLOUDKITTY_READ_EVERY_MINUTES as i64) * 60_000;
    if ctx.memory.recall::<bool>(&read_key, read_every_ms, now) == Some(true) {
        return;
    }
    ctx.memory.remember(read_key, true, now);

    let mut rated = Vec::new();
    for period in get_cloudkitty_periods(now) {
        let rows = match read_cloudkitty_v2(ctx, &period).await {
            Some(r) => Some(r),
            None => read_cloudkitty_v1(ctx, &period).await,
        };
        let Some(rows) = rows else {
            return;
        };
        for (project_id, rate) in add_cloudkitty_rows(&rows) {
            rated.push(RatingRowRecord {
                project_id,
                period: period.month.clone(),
                rate,
            });
        }
    }
    inventory.rated = Some(rated);
    inventory.regions = rated_for;
}
