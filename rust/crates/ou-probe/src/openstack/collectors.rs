//! All 17 OpenStack service collectors (`packages/Probe/Utils/OpenStack/Collectors/*.ts` at
//! `9d77202ce4e`): Identity, Compute, Placement (+ AllocationCandidates), Network, Volume, Image,
//! BareMetal, Orchestration, ContainerInfra, SharedFileSystems, LoadBalancer, Database, Metric,
//! Dns, ObjectStore, KeyManager, and Rating.

use crate::openstack::client::{
    encode_uri_component, map_with_limit, take_read_turn, OpenStackGetOptions,
    OpenStackListOptions, OpenStackPaging, OpenStackQuery, OpenStackQueryValue, OpenStackReadSpec,
    OpenStackReadState, OpenStackReadTurns, OpenStackServiceRun,
    OPENSTACK_CANDIDATE_READS_PER_COLLECTION, OPENSTACK_CANDIDATE_RESULT_LIMIT,
    OPENSTACK_DHCP_AGENT_READS_PER_ROUND, OPENSTACK_DHCP_AGENT_ROUND_EVERY_MINUTES,
    OPENSTACK_PER_PART_READS_PER_COLLECTION, OPENSTACK_PROJECT_LIMIT_READS_PER_COLLECTION,
};
use crate::openstack::inventory::{
    read_openstack_instance_actions, read_openstack_instances, to_cinder_backup, to_cinder_pool,
    to_cinder_service, to_cinder_snapshot, to_cinder_volume, to_designate_recordset,
    to_designate_service_status, to_designate_zone, to_glance_image, to_gnocchi_status,
    to_heat_engine, to_heat_stack, to_heat_stack_resources, to_ironic_conductor, to_ironic_node,
    to_keystone_domain, to_keystone_project, to_magnum_cluster, to_magnum_cluster_details,
    to_magnum_conductor, to_manila_service, to_manila_share, to_neutron_agent,
    to_neutron_floating_ip, to_neutron_network, to_neutron_port, to_neutron_router,
    to_neutron_subnet, to_neutron_subnet_availabilities, to_neutron_vpn_connection,
    to_neutron_vpn_service, to_nova_aggregate, to_nova_flavor, to_nova_hypervisor, to_nova_service,
    to_octavia_amphora, to_octavia_listener, to_octavia_load_balancer, to_octavia_member,
    to_octavia_pool, to_octavia_stats, to_swift_container, to_swift_recon_replication,
    to_swift_ring_name, to_trove_instance, CinderLimitsRecord, HeatStackRecord, HeatStackResources,
    MagnumClusterDetails, MagnumClusterRecord, NeutronDhcpAgentNetworksRecord,
    NeutronL3AgentRecord, NeutronPortRecord, NeutronQuotaDetail, NeutronQuotaRecord,
    NeutronSubnetAvailabilityRecord, NovaFlavorRecord, NovaLimitsRecord, NovaQuotaDetail,
    NovaQuotaRecord, OctaviaListenerRecord, OctaviaLoadBalancerRecord, OctaviaMemberRecord,
    OctaviaPoolRecord, OctaviaRateScope, OctaviaRates, OctaviaStats, OpenStackBareMetalInventory,
    OpenStackComputeInventory, OpenStackContainerInfraInventory, OpenStackDatabaseInventory,
    OpenStackDnsInventory, OpenStackIdentityInventory, OpenStackImageInventory,
    OpenStackKeyManagerInventory, OpenStackLoadBalancerInventory, OpenStackMetricInventory,
    OpenStackNetworkInventory, OpenStackObjectStoreInventory, OpenStackOrchestrationInventory,
    OpenStackPlacementInventory, OpenStackRatingInventory, OpenStackSharedFileSystemsInventory,
    OpenStackVolumeInventory, PlacementAllocationRecord, PlacementFlavorAnswer,
    PlacementInventoryRecord, PlacementProviderRecord, RatingRowRecord, SwiftReconServerRecord,
};
use crate::openstack::keystone::{
    get_openstack_compute_root_url, OpenStackCollectorMemory, OpenStackKeystoneSession,
};
use crate::openstack::transport::OpenStackTransportError;
use crate::openstack::types::{
    add_cloudkitty_rows, get_cloudkitty_periods, get_openstack_candidates_query,
    get_openstack_capacity_host_state, get_openstack_placement_answer,
    get_openstack_short_host_name, json_to_f64, json_to_text, read_cloudkitty_report,
    read_cloudkitty_summary, read_openstack_allocation_candidates, CloudKittyPeriod, CloudKittyRow,
    OpenStackCandidateHost, OpenStackCollectionOptions, OpenStackFlavorRequest,
    OpenStackInstanceReadMode, OpenStackPlacementAnswer, OPENSTACK_CLOUDKITTY_MOST_PAGES,
    OPENSTACK_CLOUDKITTY_PAGE_SIZE, OPENSTACK_CLOUDKITTY_READ_EVERY_MINUTES,
};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

mod services;

pub use services::*;

#[derive(Debug, Clone)]
pub struct OpenStackProjectRef {
    pub id: String,
    pub name: Option<String>,
}

pub type GetProjectsFn = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = Option<Vec<OpenStackProjectRef>>> + Send>>
        + Send
        + Sync,
>;

/// Shared context passed to every service collector (`OpenStackCollectorContext`).
pub struct OpenStackCollectorContext {
    pub run: Arc<OpenStackServiceRun>,
    pub session: Arc<OpenStackKeystoneSession>,
    pub memory: Arc<OpenStackCollectorMemory>,
    pub memory_key: String,
    pub options: OpenStackCollectionOptions,
    pub is_summary_mode: bool,
    pub get_projects: GetProjectsFn,
}

impl std::fmt::Debug for OpenStackCollectorContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenStackCollectorContext")
            .field("service", &self.run.service)
            .field("region_name", &self.run.region_name)
            .finish()
    }
}

fn iso_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// =========================================================================
// 1. Identity (Keystone)
// =========================================================================

pub async fn collect_identity(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackIdentityInventory,
) {
    let run = &ctx.run;
    let warn_truncated = |what: &str, truncated: bool| {
        if truncated {
            run.push_warning(format!(
                "Keystone cut its list of {what} short at its list_limit, so some are missing here."
            ));
        }
    };

    if let Some(domains) = run
        .read(OpenStackReadSpec::inventory("domains"), || {
            run.client.list(OpenStackListOptions {
                read: "domains".to_string(),
                path: "/domains".to_string(),
                key: "domains".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.domains = Some(domains.items.iter().map(to_keystone_domain).collect());
        warn_truncated("domains", domains.is_truncated);
    }

    if let Some(projects) = run
        .read(OpenStackReadSpec::inventory("projects"), || {
            run.client.list(OpenStackListOptions {
                read: "projects".to_string(),
                path: "/projects".to_string(),
                key: "projects".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.projects = Some(projects.items.iter().map(to_keystone_project).collect());
        warn_truncated("projects", projects.is_truncated);
    }

    if let Some(regions) = run
        .read(OpenStackReadSpec::metric("regions"), || {
            run.client.list(OpenStackListOptions {
                read: "regions".to_string(),
                path: "/regions".to_string(),
                key: "regions".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.region_count = Some(regions.items.len());
    }

    if let Some(users) = run
        .read(
            OpenStackReadSpec::metric("users").quiet_when_refused(),
            || {
                run.client.list(OpenStackListOptions {
                    read: "users".to_string(),
                    path: "/users".to_string(),
                    key: "users".to_string(),
                    paging: OpenStackPaging::None,
                    query: Vec::new(),
                    id_field: None,
                    url: None,
                })
            },
        )
        .await
    {
        inventory.user_count = Some(users.items.len());
    }

    if let Some(groups) = run
        .read(
            OpenStackReadSpec::metric("groups").quiet_when_refused(),
            || {
                run.client.list(OpenStackListOptions {
                    read: "groups".to_string(),
                    path: "/groups".to_string(),
                    key: "groups".to_string(),
                    paging: OpenStackPaging::None,
                    query: Vec::new(),
                    id_field: None,
                    url: None,
                })
            },
        )
        .await
    {
        inventory.group_count = Some(groups.items.len());
    }
}

// =========================================================================
// 2. Compute (Nova)
// =========================================================================

pub const WANTED_COMPUTE_MICROVERSION: &str = "2.87";
const HYPERVISOR_PAGING_MICROVERSION: &str = "2.33";
const INSTANCE_ACTION_CHANGES_MICROVERSION: &str = "2.58";

fn parse_microversion(value: &str) -> Option<(u32, u32)> {
    let (a, b) = value.split_once('.')?;
    if b.contains('.') {
        return None;
    }
    Some((a.parse().ok()?, b.parse().ok()?))
}

pub fn compare_microversions(first: &str, second: &str) -> std::cmp::Ordering {
    match (parse_microversion(first), parse_microversion(second)) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => std::cmp::Ordering::Equal,
    }
}

pub fn choose_compute_microversion(body: &Map<String, Value>) -> Option<String> {
    let versions = body.get("versions")?.as_array()?;
    for ver in versions {
        if ver.get("id").and_then(Value::as_str) != Some("v2.1") {
            continue;
        }
        let max = ver.get("version").and_then(Value::as_str)?;
        parse_microversion(max)?;
        if compare_microversions(max, WANTED_COMPUTE_MICROVERSION).is_lt() {
            return Some(max.to_string());
        }
        if let Some(min) = ver.get("min_version").and_then(Value::as_str) {
            if parse_microversion(min).is_some()
                && compare_microversions(min, WANTED_COMPUTE_MICROVERSION).is_gt()
            {
                return Some(min.to_string());
            }
        }
        return Some(WANTED_COMPUTE_MICROVERSION.to_string());
    }
    None
}

pub fn compute_microversion_headers(microversion: Option<&str>) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    if let Some(mv) = microversion {
        headers.insert("OpenStack-API-Version".to_string(), format!("compute {mv}"));
        headers.insert("X-OpenStack-Nova-API-Version".to_string(), mv.to_string());
    }
    headers
}

const NOVA_QUOTA_NAMES: [&str; 14] = [
    "cores",
    "instances",
    "key_pairs",
    "metadata_items",
    "ram",
    "server_groups",
    "server_group_members",
    "fixed_ips",
    "floating_ips",
    "security_group_rules",
    "security_groups",
    "injected_file_content_bytes",
    "injected_file_path_bytes",
    "injected_files",
];

fn to_nova_quota(project: &OpenStackProjectRef, body: &Map<String, Value>) -> NovaQuotaRecord {
    let quota_set = body.get("quota_set").and_then(Value::as_object);
    let mut quotas = BTreeMap::new();
    for name in NOVA_QUOTA_NAMES {
        let detail = quota_set
            .and_then(|qs| qs.get(name))
            .and_then(Value::as_object);
        let read_num = |k: &str| {
            detail
                .and_then(|d| d.get(k))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        };
        quotas.insert(
            name.to_string(),
            NovaQuotaDetail {
                in_use: read_num("in_use"),
                reserved: read_num("reserved"),
                limit: read_num("limit"),
            },
        );
    }
    NovaQuotaRecord {
        project_id: project.id.clone(),
        project_name: project.name.clone(),
        quotas,
    }
}

fn to_nova_limits(project: &OpenStackProjectRef, body: &Map<String, Value>) -> NovaLimitsRecord {
    let abs = body
        .get("limits")
        .and_then(Value::as_object)
        .and_then(|l| l.get("absolute"))
        .and_then(Value::as_object);
    let read_num = |k: &str| abs.and_then(|a| a.get(k)).and_then(Value::as_f64);
    NovaLimitsRecord {
        project_id: project.id.clone(),
        project_name: project.name.clone(),
        max_total_cores: read_num("maxTotalCores"),
        total_cores_used: read_num("totalCoresUsed"),
        max_total_ram_size: read_num("maxTotalRAMSize"),
        total_ram_used: read_num("totalRAMUsed"),
        max_total_instances: read_num("maxTotalInstances"),
        total_instances_used: read_num("totalInstancesUsed"),
    }
}

pub async fn collect_compute(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackComputeInventory,
) -> Option<OpenStackInstanceReadMode> {
    let run = &ctx.run;
    let client = &run.client;

    let root_url = get_openstack_compute_root_url(&client.base_url);
    let versions = run
        .read(
            OpenStackReadSpec::metric("versions").open_to_anyone(),
            || {
                client.get(OpenStackGetOptions {
                    read: "its versions".to_string(),
                    url: Some(root_url.clone()),
                    without_token: true,
                    accepts_multiple_choices: true,
                    ..Default::default()
                })
            },
        )
        .await;

    inventory.microversion = versions
        .as_ref()
        .and_then(|v| choose_compute_microversion(&v.body));
    client.set_headers(compute_microversion_headers(
        inventory.microversion.as_deref(),
    ));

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
        inventory.services = Some(services.items.iter().map(to_nova_service).collect());
    }

    let can_page_hypervisors = inventory
        .microversion
        .as_deref()
        .is_some_and(|mv| compare_microversions(mv, HYPERVISOR_PAGING_MICROVERSION).is_ge());

    if let Some(hypervisors) = run
        .read(OpenStackReadSpec::inventory("hypervisors"), || {
            client.list(OpenStackListOptions {
                read: "hypervisors".to_string(),
                path: "/os-hypervisors/detail".to_string(),
                key: "hypervisors".to_string(),
                paging: if can_page_hypervisors {
                    OpenStackPaging::Links
                } else {
                    OpenStackPaging::None
                },
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.hypervisors = Some(hypervisors.items.iter().map(to_nova_hypervisor).collect());
    }

    if let Some(aggregates) = run
        .read(OpenStackReadSpec::metric("aggregates"), || {
            client.list(OpenStackListOptions {
                read: "aggregates".to_string(),
                path: "/os-aggregates".to_string(),
                key: "aggregates".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.aggregates = Some(aggregates.items.iter().map(to_nova_aggregate).collect());
    }

    if let Some(zones) = run
        .read(OpenStackReadSpec::metric("availability zones"), || {
            client.list(OpenStackListOptions {
                read: "availability zones".to_string(),
                path: "/os-availability-zone".to_string(),
                key: "availabilityZoneInfo".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.availability_zone_count = Some(zones.items.len());
    }

    if let Some(flavors) = run
        .read(OpenStackReadSpec::inventory("flavors"), || {
            client.list(OpenStackListOptions {
                read: "flavors".to_string(),
                path: "/flavors/detail".to_string(),
                key: "flavors".to_string(),
                paging: OpenStackPaging::Links,
                query: vec![("is_public".to_string(), OpenStackQueryValue::str("None"))],
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.flavors = Some(flavors.items.iter().map(to_nova_flavor).collect());
    }

    let state_key = format!("{}/{}/instances", ctx.memory_key, run.region_name);
    let instances = run
        .read(OpenStackReadSpec::inventory("servers"), || {
            read_openstack_instances(client, &ctx.memory, &state_key, None)
        })
        .await;

    let read_mode = instances.as_ref().map(|i| i.mode);

    if let Some(ref inst) = instances {
        inventory.servers = Some(inst.servers.clone());
        if inst.is_own_project_only {
            run.push_warning(format!(
                "{} refused every project's servers, so only this credential's own project's are read.",
                client.describe()
            ));
        }

        let can_ask_for_changes = inventory.microversion.as_deref().is_some_and(|mv| {
            compare_microversions(mv, INSTANCE_ACTION_CHANGES_MICROVERSION).is_ge()
        });
        let next_cursor = ctx
            .memory
            .get_instance_state(&state_key, client.now())
            .map(|s| s.cursor);
        let actions_key = format!("{state_key}/actions");
        if let Some(actions) = run
            .read(
                OpenStackReadSpec::metric("instance actions").quiet_when_refused(),
                || {
                    read_openstack_instance_actions(
                        client,
                        &ctx.memory,
                        &actions_key,
                        &inst.servers,
                        can_ask_for_changes,
                        next_cursor.as_deref(),
                    )
                },
            )
            .await
        {
            inventory.instance_action_notifications = Some(actions.notifications);
        }
    }

    if ctx.options.collect_project_limits {
        collect_compute_project_limits(ctx, inventory).await;
    }

    read_mode
}

async fn collect_compute_project_limits(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackComputeInventory,
) {
    let Some(projects) = (ctx.get_projects)().await else {
        return;
    };
    let run = &ctx.run;
    let client = &run.client;
    let own_project_id = ctx.session.get_token().project_id;

    let quotas = OpenStackReadTurns::<NovaQuotaRecord>::new(
        Arc::clone(&ctx.memory),
        format!("{}/{}/nova-quotas", ctx.memory_key, run.region_name),
        client.now(),
    );
    let _ = run
        .read(OpenStackReadSpec::metric("project quotas"), || async {
            quotas
                .read(
                    &projects,
                    OPENSTACK_PROJECT_LIMIT_READS_PER_COLLECTION,
                    |p| p.id.clone(),
                    |project| async move {
                        let ans = client
                            .get(OpenStackGetOptions {
                                read: "a project's quotas".to_string(),
                                path: Some(format!(
                                    "/os-quota-sets/{}/detail",
                                    encode_uri_component(&project.id)
                                )),
                                ..Default::default()
                            })
                            .await?;
                        Ok(to_nova_quota(&project, &ans.body))
                    },
                )
                .await
        })
        .await;
    inventory.quotas = Some(quotas.get_records(&projects, |p| p.id.clone()));

    let limits = OpenStackReadTurns::<NovaLimitsRecord>::new(
        Arc::clone(&ctx.memory),
        format!("{}/{}/nova-limits", ctx.memory_key, run.region_name),
        client.now(),
    );
    let _ = run
        .read(OpenStackReadSpec::metric("project limits"), || async {
            limits
                .read(
                    &projects,
                    OPENSTACK_PROJECT_LIMIT_READS_PER_COLLECTION,
                    |p| p.id.clone(),
                    |project| {
                        let own = own_project_id.clone();
                        async move {
                            let query = if own.as_deref() == Some(project.id.as_str()) {
                                Vec::new()
                            } else {
                                vec![(
                                    "tenant_id".to_string(),
                                    OpenStackQueryValue::str(project.id.clone()),
                                )]
                            };
                            let ans = client
                                .get(OpenStackGetOptions {
                                    read: "a project's limits".to_string(),
                                    path: Some("/limits".to_string()),
                                    query,
                                    ..Default::default()
                                })
                                .await?;
                            Ok(to_nova_limits(&project, &ans.body))
                        }
                    },
                )
                .await
        })
        .await;
    inventory.limits = Some(limits.get_records(&projects, |p| p.id.clone()));
}

// =========================================================================
// 3. Placement + Allocation Candidates
// =========================================================================

pub const PLACEMENT_READS_AT_ONCE: usize = 4;
pub const OPENSTACK_CANDIDATES_MICROVERSION: &str = "placement 1.29";
const PLACEMENT_REMEMBERED_FOR_IN_MS: i64 = 24 * 60 * 60_000;
const CANDIDATES_REFUSED_REMEMBERED_FOR_IN_MS: i64 = 60 * 60_000;

#[derive(Debug, Default)]
struct PlacementMemory {
    known: HashMap<String, PlacementProviderRecord>,
    cursor: usize,
}

#[derive(Debug, Clone)]
pub struct OpenStackCapacityFacts {
    pub flavors: Vec<NovaFlavorRecord>,
    pub hosts_by_short_name: HashMap<String, OpenStackCandidateHost>,
}

fn capacity_facts_key(memory_key: &str, region_name: &str) -> String {
    format!("{memory_key}/{region_name}/capacity-facts")
}

pub fn get_openstack_capacity_facts(
    compute: &OpenStackComputeInventory,
) -> Option<OpenStackCapacityFacts> {
    let flavors = compute.flavors.as_ref()?.clone();
    let mut aggregates_of_host: HashMap<String, Vec<String>> = HashMap::new();
    for agg in compute.aggregates.as_deref().unwrap_or(&[]) {
        if agg.is_zone_only {
            continue;
        }
        let Some(ref agg_name) = agg.name else {
            continue;
        };
        for host in &agg.hosts {
            let short = get_openstack_short_host_name(host);
            aggregates_of_host
                .entry(short)
                .or_default()
                .push(agg_name.clone());
        }
    }

    let mut hosts_by_short_name = HashMap::new();
    for svc in compute.services.as_deref().unwrap_or(&[]) {
        if svc.binary.as_deref() != Some("nova-compute") {
            continue;
        }
        let Some(ref host) = svc.host else {
            continue;
        };
        let short = get_openstack_short_host_name(host);
        hosts_by_short_name.insert(
            short.clone(),
            OpenStackCandidateHost {
                name: host.clone(),
                zone: svc.zone.clone(),
                aggregates: aggregates_of_host.get(&short).cloned().unwrap_or_default(),
                state: get_openstack_capacity_host_state(
                    svc.state.as_deref(),
                    svc.status.as_deref(),
                ),
            },
        );
    }

    Some(OpenStackCapacityFacts {
        flavors,
        hosts_by_short_name,
    })
}

pub fn remember_openstack_capacity_facts(
    memory: &OpenStackCollectorMemory,
    memory_key: &str,
    region_name: &str,
    compute: Option<&OpenStackComputeInventory>,
    now_ms: i64,
) {
    if let Some(facts) = compute.and_then(get_openstack_capacity_facts) {
        memory.remember(capacity_facts_key(memory_key, region_name), facts, now_ms);
    }
}

fn to_placement_inventories(body: &Map<String, Value>) -> Vec<PlacementInventoryRecord> {
    let Some(invs) = body.get("inventories").and_then(Value::as_object) else {
        return Vec::new();
    };
    invs.iter()
        .map(|(rc, val)| PlacementInventoryRecord {
            resource_class: rc.clone(),
            total: val
                .get("total")
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite()),
            reserved: val
                .get("reserved")
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite()),
            allocation_ratio: val
                .get("allocation_ratio")
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite()),
        })
        .collect()
}

fn to_placement_usages(body: &Map<String, Value>) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    if let Some(usages) = body.get("usages").and_then(Value::as_object) {
        for (rc, val) in usages {
            if let Some(n) = val.as_f64().filter(|f| f.is_finite()) {
                out.insert(rc.clone(), n);
            }
        }
    }
    out
}

fn to_placement_allocations(body: &Map<String, Value>) -> Vec<PlacementAllocationRecord> {
    let mut out = Vec::new();
    if let Some(allocs) = body.get("allocations").and_then(Value::as_object) {
        for (consumer_id, val) in allocs {
            if let Some(resources) = val.get("resources").and_then(Value::as_object) {
                for (rc, amt) in resources {
                    if let Some(amount) = amt.as_f64().filter(|f| f.is_finite()) {
                        out.push(PlacementAllocationRecord {
                            consumer_id: consumer_id.clone(),
                            resource_class: rc.clone(),
                            amount,
                        });
                    }
                }
            }
        }
    }
    out
}

pub async fn collect_placement(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackPlacementInventory,
) {
    let run = &ctx.run;
    let client = &run.client;

    let Some(answer) = run
        .read(OpenStackReadSpec::inventory("resource providers"), || {
            client.list(OpenStackListOptions {
                read: "resource providers".to_string(),
                path: "/resource_providers".to_string(),
                key: "resource_providers".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    else {
        return;
    };

    let mut providers: Vec<PlacementProviderRecord> = answer
        .items
        .iter()
        .filter_map(|item| {
            let uuid = item.get("uuid")?.as_str()?.to_string();
            Some(PlacementProviderRecord {
                uuid,
                name: item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(ToString::to_string),
                generation: item
                    .get("generation")
                    .and_then(Value::as_f64)
                    .filter(|f| f.is_finite()),
                inventories: None,
                usages: None,
                allocations: None,
            })
        })
        .collect();

    let mem_key = format!("{}/{}/placement", ctx.memory_key, run.region_name);
    let mem_state = ctx
        .memory
        .recall::<Arc<Mutex<PlacementMemory>>>(
            &mem_key,
            PLACEMENT_REMEMBERED_FOR_IN_MS,
            client.now(),
        )
        .unwrap_or_else(|| Arc::new(Mutex::new(PlacementMemory::default())));
    ctx.memory
        .remember(mem_key, Arc::clone(&mem_state), client.now());

    let mut inventory_is_due = HashSet::new();
    let mut to_read_now_idx = Vec::new();
    let mut moved_idx = Vec::new();
    let mut settled_idx = Vec::new();

    {
        let mut guard = mem_state.lock();
        for (idx, provider) in providers.iter_mut().enumerate() {
            if let Some(known) = guard.known.get(&provider.uuid) {
                if known.inventories.is_some() {
                    provider.inventories = known.inventories.clone();
                    provider.usages = known.usages.clone();
                    provider.allocations = known.allocations.clone();
                    if known.generation != provider.generation {
                        inventory_is_due.insert(provider.uuid.clone());
                        moved_idx.push(idx);
                    } else {
                        settled_idx.push(idx);
                    }
                    continue;
                }
            }
            inventory_is_due.insert(provider.uuid.clone());
            to_read_now_idx.push(idx);
        }

        let remaining_budget = OPENSTACK_PER_PART_READS_PER_COLLECTION
            .saturating_sub(to_read_now_idx.len())
            .saturating_sub(moved_idx.len());
        let (turn, next_cursor) = take_read_turn(&settled_idx, remaining_budget, guard.cursor);
        guard.cursor = next_cursor;
        settled_idx = turn;
    }

    let mut to_read_indices: Vec<usize> = to_read_now_idx;
    to_read_indices.extend(
        moved_idx
            .into_iter()
            .take(OPENSTACK_PER_PART_READS_PER_COLLECTION),
    );
    to_read_indices.extend(settled_idx);

    let providers_shared = Arc::new(Mutex::new(providers));

    // Pass 1: inventories (when due) & usages
    let inv_due_shared = Arc::new(inventory_is_due);
    {
        let provs = Arc::clone(&providers_shared);
        let mem = Arc::clone(&mem_state);
        let inv_due = Arc::clone(&inv_due_shared);
        let indices = to_read_indices.clone();
        let _ = run
            .read(
                OpenStackReadSpec::inventory("inventories and usages"),
                || async move {
                    let first_error: Arc<Mutex<Option<OpenStackTransportError>>> =
                        Arc::new(Mutex::new(None));
                    let err_ref = Arc::clone(&first_error);
                    map_with_limit(indices, PLACEMENT_READS_AT_ONCE, move |idx| {
                        let provs = Arc::clone(&provs);
                        let mem = Arc::clone(&mem);
                        let inv_due = Arc::clone(&inv_due);
                        let err_ref = Arc::clone(&err_ref);
                        let client = Arc::clone(client);
                        async move {
                            if err_ref.lock().is_some() {
                                return;
                            }
                            let uuid = provs.lock()[idx].uuid.clone();
                            let path =
                                format!("/resource_providers/{}", encode_uri_component(&uuid));
                            let mut updated_inv = None;
                            let mut updated_gen = None;
                            if inv_due.contains(&uuid) {
                                match client
                                    .get(OpenStackGetOptions {
                                        read: "a provider's inventories".to_string(),
                                        path: Some(format!("{path}/inventories")),
                                        ..Default::default()
                                    })
                                    .await
                                {
                                    Ok(ans) => {
                                        updated_inv = Some(to_placement_inventories(&ans.body));
                                        updated_gen = ans
                                            .body
                                            .get("resource_provider_generation")
                                            .and_then(Value::as_f64)
                                            .filter(|f| f.is_finite());
                                    }
                                    Err(err) => {
                                        let mut g = err_ref.lock();
                                        if g.is_none() {
                                            *g = Some(err);
                                        }
                                        return;
                                    }
                                }
                            }

                            match client
                                .get(OpenStackGetOptions {
                                    read: "a provider's usages".to_string(),
                                    path: Some(format!("{path}/usages")),
                                    ..Default::default()
                                })
                                .await
                            {
                                Ok(ans) => {
                                    let usages = to_placement_usages(&ans.body);
                                    let snapshot = {
                                        let mut pguard = provs.lock();
                                        let p = &mut pguard[idx];
                                        if let Some(inv) = updated_inv {
                                            p.inventories = Some(inv);
                                        }
                                        if let Some(gen_val) = updated_gen {
                                            p.generation = Some(gen_val);
                                        }
                                        p.usages = Some(usages);
                                        p.clone()
                                    };
                                    mem.lock().known.insert(uuid, snapshot);
                                }
                                Err(err) => {
                                    let mut g = err_ref.lock();
                                    if g.is_none() {
                                        *g = Some(err);
                                    }
                                }
                            }
                        }
                    })
                    .await;

                    if let Some(err) = first_error.lock().take() {
                        return Err(err);
                    }
                    Ok(())
                },
            )
            .await;
    }

    // Prune gone providers from placement memory
    {
        let pguard = providers_shared.lock();
        let mut mguard = mem_state.lock();
        if mguard.known.len() > pguard.len() {
            let present: HashSet<&str> = pguard.iter().map(|p| p.uuid.as_str()).collect();
            mguard.known.retain(|k, _| present.contains(k.as_str()));
        }
    }

    // Pass 2: allocations (skipped in summary mode)
    if ctx.is_summary_mode {
        for p in providers_shared.lock().iter_mut() {
            p.allocations = None;
        }
    } else {
        let alloc_indices: Vec<usize> = to_read_indices
            .into_iter()
            .take(OPENSTACK_PER_PART_READS_PER_COLLECTION)
            .collect();
        let provs = Arc::clone(&providers_shared);
        let mem = Arc::clone(&mem_state);
        let _ = run
            .read(OpenStackReadSpec::metric("allocations"), || async move {
                let first_error: Arc<Mutex<Option<OpenStackTransportError>>> =
                    Arc::new(Mutex::new(None));
                let err_ref = Arc::clone(&first_error);
                map_with_limit(alloc_indices, PLACEMENT_READS_AT_ONCE, move |idx| {
                    let provs = Arc::clone(&provs);
                    let mem = Arc::clone(&mem);
                    let err_ref = Arc::clone(&err_ref);
                    let client = Arc::clone(client);
                    async move {
                        if err_ref.lock().is_some() {
                            return;
                        }
                        let uuid = provs.lock()[idx].uuid.clone();
                        match client
                            .get(OpenStackGetOptions {
                                read: "a provider's allocations".to_string(),
                                path: Some(format!(
                                    "/resource_providers/{}/allocations",
                                    encode_uri_component(&uuid)
                                )),
                                ..Default::default()
                            })
                            .await
                        {
                            Ok(ans) => {
                                let allocs = to_placement_allocations(&ans.body);
                                let snapshot = {
                                    let mut pguard = provs.lock();
                                    pguard[idx].allocations = Some(allocs);
                                    pguard[idx].clone()
                                };
                                mem.lock().known.insert(uuid, snapshot);
                            }
                            Err(err) => {
                                let mut g = err_ref.lock();
                                if g.is_none() {
                                    *g = Some(err);
                                }
                            }
                        }
                    }
                })
                .await;

                if let Some(err) = first_error.lock().take() {
                    return Err(err);
                }
                Ok(())
            })
            .await;
    }

    let final_providers = providers_shared.lock().clone();
    inventory.providers = Some(final_providers);

    // Pass 3: allocation candidates
    collect_allocation_candidates(ctx, inventory).await;
}

#[derive(Debug, Clone)]
struct FlavorShape {
    key: String,
    query: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
struct AskedCandidateAnswer {
    asked_at: String,
    answer: OpenStackPlacementAnswer,
}

fn shape_of(request: &OpenStackFlavorRequest) -> FlavorShape {
    let query = get_openstack_candidates_query(request);
    let key = format!(
        "{}|{}",
        query.get("resources").map(String::as_str).unwrap_or(""),
        query.get("required").map(String::as_str).unwrap_or("")
    );
    FlavorShape { key, query }
}

async fn collect_allocation_candidates(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackPlacementInventory,
) {
    let run = &ctx.run;
    let client = &run.client;
    let now = client.now();

    let Some(facts) = ctx.memory.recall::<OpenStackCapacityFacts>(
        &capacity_facts_key(&ctx.memory_key, &run.region_name),
        PLACEMENT_REMEMBERED_FOR_IN_MS,
        now,
    ) else {
        return;
    };

    let askable: Vec<&NovaFlavorRecord> = facts
        .flavors
        .iter()
        .filter(|f| {
            !f.is_disabled
                && f.id.as_deref().is_some_and(|s| !s.is_empty())
                && !f.request.resources.is_empty()
        })
        .collect();

    let mut shape_order: Vec<FlavorShape> = Vec::new();
    let mut seen_shapes: HashSet<String> = HashSet::new();
    for flavor in &askable {
        let shape = shape_of(&flavor.request);
        if seen_shapes.insert(shape.key.clone()) {
            shape_order.push(shape);
        }
    }

    let turns = OpenStackReadTurns::<AskedCandidateAnswer>::new(
        Arc::clone(&ctx.memory),
        format!("{}/{}/candidates", ctx.memory_key, run.region_name),
        now,
    );

    let refused_key = format!("{}/{}/candidates/refused", ctx.memory_key, run.region_name);
    let is_refused =
        ctx.memory
            .recall::<bool>(&refused_key, CANDIDATES_REFUSED_REMEMBERED_FOR_IN_MS, now)
            == Some(true);

    if !is_refused && !client.has_been_slow() {
        let mut provider_names: HashMap<String, String> = HashMap::new();
        for p in inventory.providers.as_deref().unwrap_or(&[]) {
            if let Some(ref name) = p.name {
                provider_names.insert(p.uuid.clone(), name.clone());
            }
        }

        let prev_headers = client.headers_snapshot();
        client.set_header("OpenStack-API-Version", OPENSTACK_CANDIDATES_MICROVERSION);
        let reads_before = run.reads().len();

        let _ = run
            .read(
                OpenStackReadSpec::metric("allocation candidates").quiet_when_refused(),
                || async {
                    turns
                        .read(
                            &shape_order,
                            OPENSTACK_CANDIDATE_READS_PER_COLLECTION,
                            |s| s.key.clone(),
                            |shape| {
                                let pnames = &provider_names;
                                let hosts = &facts.hosts_by_short_name;
                                async move {
                                    let mut query: OpenStackQuery = shape
                                        .query
                                        .iter()
                                        .map(|(k, v)| (k.clone(), OpenStackQueryValue::str(v)))
                                        .collect();
                                    query.push((
                                        "limit".to_string(),
                                        OpenStackQueryValue::num(OPENSTACK_CANDIDATE_RESULT_LIMIT),
                                    ));
                                    let ans = client
                                        .get(OpenStackGetOptions {
                                            read: "allocation candidates".to_string(),
                                            path: Some("/allocation_candidates".to_string()),
                                            query,
                                            ..Default::default()
                                        })
                                        .await?;
                                    let req_count = ans
                                        .body
                                        .get("allocation_requests")
                                        .and_then(Value::as_array)
                                        .map_or(0, Vec::len);
                                    let candidates =
                                        read_openstack_allocation_candidates(&ans.body);
                                    Ok(AskedCandidateAnswer {
                                        asked_at: iso_ms(client.now()),
                                        answer: get_openstack_placement_answer(
                                            &candidates,
                                            pnames,
                                            hosts,
                                            OPENSTACK_CANDIDATE_RESULT_LIMIT,
                                            req_count,
                                        ),
                                    })
                                }
                            },
                        )
                        .await
                },
            )
            .await;

        client.set_headers(prev_headers);

        let reads_now = run.reads();
        if reads_now
            .get(reads_before)
            .is_some_and(|r| r.state == OpenStackReadState::Refused)
        {
            ctx.memory.remember(refused_key, true, client.now());
        }
    }

    // Drop retired shapes from turns memory.
    let _ = turns.get_records(&shape_order, |s| s.key.clone());

    let mut answers = Vec::new();
    for flavor in askable {
        let Some(ref flavor_id) = flavor.id else {
            continue;
        };
        let key = shape_of(&flavor.request).key;
        if let Some(rec) = turns.get_record(&key) {
            answers.push(PlacementFlavorAnswer {
                flavor_id: flavor_id.clone(),
                flavor_name: flavor.name.clone(),
                asked_at: rec.asked_at,
                answer: rec.answer,
            });
        }
    }
    if !answers.is_empty() {
        inventory.flavor_answers = Some(answers);
    }
}

// =========================================================================
// 4. Network (Neutron)
// =========================================================================

const NETWORK_FIELDS: [&str; 13] = [
    "id",
    "name",
    "tenant_id",
    "project_id",
    "status",
    "shared",
    "router:external",
    "provider:network_type",
    "provider:physical_network",
    "provider:segmentation_id",
    "subnets",
    "tags",
    "mtu",
];
const SUBNET_FIELDS: [&str; 10] = [
    "id",
    "name",
    "tenant_id",
    "project_id",
    "network_id",
    "cidr",
    "gateway_ip",
    "enable_dhcp",
    "dns_nameservers",
    "tags",
];
const ROUTER_FIELDS: [&str; 7] = [
    "id",
    "name",
    "project_id",
    "tenant_id",
    "status",
    "admin_state_up",
    "external_gateway_info",
];
const FLOATING_IP_FIELDS: [&str; 9] = [
    "id",
    "floating_ip_address",
    "floating_network_id",
    "router_id",
    "port_id",
    "fixed_ip_address",
    "status",
    "project_id",
    "tenant_id",
];
const PORT_FIELDS: [&str; 9] = [
    "id",
    "network_id",
    "mac_address",
    "device_owner",
    "device_id",
    "status",
    "binding:vif_type",
    "admin_state_up",
    "fixed_ips",
];
const NEUTRON_QUOTA_NAMES: [&str; 9] = [
    "network",
    "subnet",
    "subnetpool",
    "port",
    "router",
    "floatingip",
    "security_group",
    "security_group_rule",
    "rbac_policy",
];
const EXTENSIONS_REMEMBERED_FOR_IN_MS: i64 = 60 * 60_000;

fn fields_query(fields: &[&str]) -> OpenStackQuery {
    vec![(
        "fields".to_string(),
        OpenStackQueryValue::list(fields.iter().map(|s| (*s).to_string()).collect()),
    )]
}

fn to_neutron_quota(
    project: &OpenStackProjectRef,
    body: &Map<String, Value>,
) -> NeutronQuotaRecord {
    let quota = body.get("quota").and_then(Value::as_object);
    let mut quotas = BTreeMap::new();
    for name in NEUTRON_QUOTA_NAMES {
        let detail = quota.and_then(|q| q.get(name)).and_then(Value::as_object);
        let num = |k: &str| {
            detail
                .and_then(|d| d.get(k))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
        };
        quotas.insert(
            name.to_string(),
            NeutronQuotaDetail {
                used: num("used"),
                reserved: num("reserved"),
                limit: num("limit"),
            },
        );
    }
    NeutronQuotaRecord {
        project_id: project.id.clone(),
        project_name: project.name.clone(),
        quotas,
    }
}

pub async fn collect_network(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackNetworkInventory,
) {
    let run = &ctx.run;
    let client = &run.client;

    if let Some(agents) = run
        .read(OpenStackReadSpec::inventory("agents"), || {
            client.list(OpenStackListOptions {
                read: "agents".to_string(),
                path: "/agents".to_string(),
                key: "agents".to_string(),
                paging: OpenStackPaging::Links,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.agents = Some(agents.items.iter().map(to_neutron_agent).collect());
    }

    if let Some(networks) = run
        .read(OpenStackReadSpec::inventory("networks"), || {
            client.list(OpenStackListOptions {
                read: "networks".to_string(),
                path: "/networks".to_string(),
                key: "networks".to_string(),
                paging: OpenStackPaging::Links,
                query: fields_query(&NETWORK_FIELDS),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.networks = Some(networks.items.iter().map(to_neutron_network).collect());
    }

    if let Some(subnets) = run
        .read(OpenStackReadSpec::inventory("subnets"), || {
            client.list(OpenStackListOptions {
                read: "subnets".to_string(),
                path: "/subnets".to_string(),
                key: "subnets".to_string(),
                paging: OpenStackPaging::Links,
                query: fields_query(&SUBNET_FIELDS),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.subnets = Some(subnets.items.iter().map(to_neutron_subnet).collect());
    }

    if let Some(routers) = run
        .read(OpenStackReadSpec::inventory("routers"), || {
            client.list(OpenStackListOptions {
                read: "routers".to_string(),
                path: "/routers".to_string(),
                key: "routers".to_string(),
                paging: OpenStackPaging::Links,
                query: fields_query(&ROUTER_FIELDS),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.routers = Some(routers.items.iter().map(to_neutron_router).collect());
    }

    if let Some(fips) = run
        .read(OpenStackReadSpec::inventory("floating IPs"), || {
            client.list(OpenStackListOptions {
                read: "floating IPs".to_string(),
                path: "/floatingips".to_string(),
                key: "floatingips".to_string(),
                paging: OpenStackPaging::Links,
                query: fields_query(&FLOATING_IP_FIELDS),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.floating_ips = Some(fips.items.iter().map(to_neutron_floating_ip).collect());
    }

    if let Some(avails) = run
        .read(OpenStackReadSpec::inventory("IP availabilities"), || {
            client.list(OpenStackListOptions {
                read: "IP availabilities".to_string(),
                path: "/network-ip-availabilities".to_string(),
                key: "network_ip_availabilities".to_string(),
                paging: OpenStackPaging::Links,
                query: Vec::new(),
                id_field: Some("network_id".to_string()),
                url: None,
            })
        })
        .await
    {
        let mut records: Vec<NeutronSubnetAvailabilityRecord> = Vec::new();
        for item in &avails.items {
            records.extend(to_neutron_subnet_availabilities(item));
        }
        inventory.ip_availabilities = Some(records);
    }

    if let Some(sgs) = run
        .read(
            OpenStackReadSpec::metric("security groups").quiet_when_refused(),
            || {
                client.list(OpenStackListOptions {
                    read: "security groups".to_string(),
                    path: "/security-groups".to_string(),
                    key: "security_groups".to_string(),
                    paging: OpenStackPaging::Links,
                    query: fields_query(&["id"]),
                    id_field: None,
                    url: None,
                })
            },
        )
        .await
    {
        inventory.security_group_count = Some(sgs.items.len());
    }

    collect_neutron_l3_agents(ctx, inventory).await;
    collect_neutron_vpn(ctx, inventory).await;

    if ctx.options.collect_ports {
        collect_neutron_ports(ctx, inventory).await;
    }

    if ctx.options.collect_project_limits {
        collect_neutron_project_quotas(ctx, inventory).await;
    }

    collect_dhcp_agent_networks(ctx, inventory).await;
}

async fn collect_neutron_l3_agents(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackNetworkInventory,
) {
    let Some(agents) = inventory.agents.as_ref().filter(|a| !a.is_empty()) else {
        return;
    };
    let Some(routers) = inventory.routers.as_ref() else {
        return;
    };
    if agents
        .iter()
        .any(|a| a.binary.as_deref() == Some("ovn-controller"))
    {
        return;
    }
    let router_ids: Vec<String> = routers.iter().filter_map(|r| r.id.clone()).collect();
    let run = &ctx.run;
    let client = &run.client;

    let turns = OpenStackReadTurns::<Vec<NeutronL3AgentRecord>>::new(
        Arc::clone(&ctx.memory),
        format!("{}/{}/l3-agents", ctx.memory_key, run.region_name),
        client.now(),
    );

    let _ = run
        .read(
            OpenStackReadSpec::metric("L3 agents of routers"),
            || async {
                turns
                    .read(
                        &router_ids,
                        OPENSTACK_PER_PART_READS_PER_COLLECTION,
                        Clone::clone,
                        |router_id| async move {
                            let ans = client
                                .list(OpenStackListOptions {
                                    read: "a router's L3 agents".to_string(),
                                    path: format!(
                                        "/routers/{}/l3-agents",
                                        encode_uri_component(&router_id)
                                    ),
                                    key: "agents".to_string(),
                                    paging: OpenStackPaging::None,
                                    query: Vec::new(),
                                    id_field: None,
                                    url: None,
                                })
                                .await?;
                            Ok(ans
                                .items
                                .iter()
                                .map(|a| NeutronL3AgentRecord {
                                    router_id: router_id.clone(),
                                    agent_id: json_to_text(a.get("id")),
                                    host: json_to_text(a.get("host")),
                                    ha_state: json_to_text(a.get("ha_state")),
                                    is_alive: a.get("alive").and_then(Value::as_bool) == Some(true),
                                    is_admin_up: a.get("admin_state_up").and_then(Value::as_bool)
                                        == Some(true),
                                })
                                .collect())
                        },
                    )
                    .await
            },
        )
        .await;

    let flat: Vec<NeutronL3AgentRecord> = turns
        .get_records(&router_ids, Clone::clone)
        .into_iter()
        .flatten()
        .collect();
    inventory.l3_agents = Some(flat);
}

async fn collect_neutron_vpn(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackNetworkInventory,
) {
    let run = &ctx.run;
    let client = &run.client;
    let mem_key = format!("{}/{}/neutron-extensions", ctx.memory_key, run.region_name);

    let has_vpn =
        match ctx
            .memory
            .recall::<bool>(&mem_key, EXTENSIONS_REMEMBERED_FOR_IN_MS, client.now())
        {
            Some(v) => v,
            None => {
                let Some(exts) = run
                    .read(OpenStackReadSpec::metric("extensions"), || {
                        client.list(OpenStackListOptions {
                            read: "extensions".to_string(),
                            path: "/extensions".to_string(),
                            key: "extensions".to_string(),
                            paging: OpenStackPaging::None,
                            query: Vec::new(),
                            id_field: None,
                            url: None,
                        })
                    })
                    .await
                else {
                    return;
                };
                let found = exts
                    .items
                    .iter()
                    .any(|e| e.get("alias").and_then(Value::as_str) == Some("vpnaas"));
                ctx.memory.remember(mem_key, found, client.now());
                found
            }
        };

    if !has_vpn {
        return;
    }

    if let Some(svcs) = run
        .read(OpenStackReadSpec::metric("VPN services"), || {
            client.list(OpenStackListOptions {
                read: "VPN services".to_string(),
                path: "/vpn/vpnservices".to_string(),
                key: "vpnservices".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.vpn_services = Some(svcs.items.iter().map(to_neutron_vpn_service).collect());
    }

    if let Some(conns) = run
        .read(OpenStackReadSpec::metric("VPN site connections"), || {
            client.list(OpenStackListOptions {
                read: "VPN site connections".to_string(),
                path: "/vpn/ipsec-site-connections".to_string(),
                key: "ipsec_site_connections".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.vpn_connections =
            Some(conns.items.iter().map(to_neutron_vpn_connection).collect());
    }

    if let Some(eg) = run
        .read(OpenStackReadSpec::metric("VPN endpoint groups"), || {
            client.list(OpenStackListOptions {
                read: "VPN endpoint groups".to_string(),
                path: "/vpn/endpoint-groups".to_string(),
                key: "endpoint_groups".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.vpn_endpoint_group_count = Some(eg.items.len());
    }

    if let Some(ike) = run
        .read(OpenStackReadSpec::metric("VPN IKE policies"), || {
            client.list(OpenStackListOptions {
                read: "VPN IKE policies".to_string(),
                path: "/vpn/ikepolicies".to_string(),
                key: "ikepolicies".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.vpn_ike_policy_count = Some(ike.items.len());
    }

    if let Some(ipsec) = run
        .read(OpenStackReadSpec::metric("VPN IPsec policies"), || {
            client.list(OpenStackListOptions {
                read: "VPN IPsec policies".to_string(),
                path: "/vpn/ipsecpolicies".to_string(),
                key: "ipsecpolicies".to_string(),
                paging: OpenStackPaging::None,
                query: Vec::new(),
                id_field: None,
                url: None,
            })
        })
        .await
    {
        inventory.vpn_ipsec_policy_count = Some(ipsec.items.len());
    }
}

async fn collect_neutron_ports(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackNetworkInventory,
) {
    let run = &ctx.run;
    let client = &run.client;

    let mut scopes: Vec<OpenStackQuery> = Vec::new();
    for net_id in &ctx.options.port_network_ids {
        scopes.push(vec![(
            "network_id".to_string(),
            OpenStackQueryValue::str(net_id.clone()),
        )]);
    }
    for proj_id in &ctx.options.port_project_ids {
        scopes.push(vec![(
            "project_id".to_string(),
            OpenStackQueryValue::str(proj_id.clone()),
        )]);
    }
    if scopes.is_empty() {
        scopes.push(Vec::new());
    }

    if let Some(ports) = run
        .read(OpenStackReadSpec::metric("ports"), || async {
            let mut seen = HashSet::new();
            let mut out: Vec<NeutronPortRecord> = Vec::new();
            for mut scope in scopes {
                scope.extend(fields_query(&PORT_FIELDS));
                let ans = client
                    .list(OpenStackListOptions {
                        read: "ports".to_string(),
                        path: "/ports".to_string(),
                        key: "ports".to_string(),
                        paging: OpenStackPaging::Links,
                        query: scope,
                        id_field: None,
                        url: None,
                    })
                    .await?;
                for item in &ans.items {
                    let port = to_neutron_port(item);
                    if let Some(ref pid) = port.id {
                        if seen.insert(pid.clone()) {
                            out.push(port);
                        }
                    }
                }
            }
            Ok(out)
        })
        .await
    {
        inventory.ports = Some(ports);
    }
}

async fn collect_neutron_project_quotas(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackNetworkInventory,
) {
    let Some(projects) = (ctx.get_projects)().await else {
        return;
    };
    let run = &ctx.run;
    let client = &run.client;
    let turns = OpenStackReadTurns::<NeutronQuotaRecord>::new(
        Arc::clone(&ctx.memory),
        format!("{}/{}/neutron-quotas", ctx.memory_key, run.region_name),
        client.now(),
    );
    let _ = run
        .read(OpenStackReadSpec::metric("project quotas"), || async {
            turns
                .read(
                    &projects,
                    OPENSTACK_PROJECT_LIMIT_READS_PER_COLLECTION,
                    |p| p.id.clone(),
                    |project| async move {
                        let ans = client
                            .get(OpenStackGetOptions {
                                read: "a project's quotas".to_string(),
                                path: Some(format!(
                                    "/quotas/{}/details.json",
                                    encode_uri_component(&project.id)
                                )),
                                ..Default::default()
                            })
                            .await?;
                        Ok(to_neutron_quota(&project, &ans.body))
                    },
                )
                .await
        })
        .await;
    inventory.quotas = Some(turns.get_records(&projects, |p| p.id.clone()));
}

async fn collect_dhcp_agent_networks(
    ctx: &OpenStackCollectorContext,
    inventory: &mut OpenStackNetworkInventory,
) {
    if ctx.is_summary_mode {
        return;
    }
    let agent_ids: Vec<String> = inventory
        .agents
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|a| a.binary.as_deref() == Some("neutron-dhcp-agent"))
        .filter_map(|a| a.id.clone())
        .collect();
    if agent_ids.is_empty() {
        return;
    }
    let run = &ctx.run;
    let client = &run.client;
    let mem_key = format!("{}/{}/dhcp-agent-networks", ctx.memory_key, run.region_name);
    let turns = OpenStackReadTurns::<NeutronDhcpAgentNetworksRecord>::new(
        Arc::clone(&ctx.memory),
        mem_key.clone(),
        client.now(),
    );

    let round_key = format!("{mem_key}/round");
    let is_due = ctx
        .memory
        .recall::<bool>(
            &round_key,
            OPENSTACK_DHCP_AGENT_ROUND_EVERY_MINUTES * 60_000 - 30_000,
            client.now(),
        )
        .is_none();
    let last_round_start = run.started_at() + (client.deadline_at() - run.started_at()) / 2;

    if is_due
        && !run.is_stopped()
        && client.paused_for_in_ms() == 0
        && client.now() < last_round_start
    {
        ctx.memory.remember(round_key, true, client.now());
        let _ = run
            .read(
                OpenStackReadSpec::metric("networks of DHCP agents").quiet_when_refused(),
                || async {
                    turns
                        .read(
                            &agent_ids,
                            OPENSTACK_DHCP_AGENT_READS_PER_ROUND,
                            Clone::clone,
                            |agent_id| async move {
                                let ans = client
                                    .list(OpenStackListOptions {
                                        read: "a DHCP agent's networks".to_string(),
                                        path: format!(
                                            "/agents/{}/dhcp-networks",
                                            encode_uri_component(&agent_id)
                                        ),
                                        key: "networks".to_string(),
                                        paging: OpenStackPaging::None,
                                        query: Vec::new(),
                                        id_field: None,
                                        url: None,
                                    })
                                    .await?;
                                let network_ids = ans
                                    .items
                                    .iter()
                                    .filter_map(|n| {
                                        n.get("id").and_then(Value::as_str).map(ToString::to_string)
                                    })
                                    .collect();
                                Ok(NeutronDhcpAgentNetworksRecord {
                                    agent_id,
                                    network_ids,
                                })
                            },
                        )
                        .await
                },
            )
            .await;
    }

    inventory.dhcp_agent_networks = Some(turns.get_records(&agent_ids, Clone::clone));
}
