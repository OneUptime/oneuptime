//! Per-service OpenStack inventory containers, incremental Nova reader, and instance actions.

use super::*;

// =========================================================================
// Per-service inventory containers
// =========================================================================

#[derive(Debug, Clone, Default)]
pub struct OpenStackIdentityInventory {
    pub domains: Option<Vec<KeystoneDomainRecord>>,
    pub projects: Option<Vec<KeystoneProjectRecord>>,
    pub region_count: Option<usize>,
    pub user_count: Option<usize>,
    pub group_count: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackComputeInventory {
    pub microversion: Option<String>,
    pub services: Option<Vec<NovaServiceRecord>>,
    pub hypervisors: Option<Vec<NovaHypervisorRecord>>,
    pub aggregates: Option<Vec<NovaAggregateRecord>>,
    pub availability_zone_count: Option<usize>,
    pub flavors: Option<Vec<NovaFlavorRecord>>,
    pub servers: Option<Vec<NovaServerRecord>>,
    pub quotas: Option<Vec<NovaQuotaRecord>>,
    pub limits: Option<Vec<NovaLimitsRecord>>,
    pub instance_action_notifications: Option<Vec<Value>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackPlacementInventory {
    pub providers: Option<Vec<PlacementProviderRecord>>,
    pub flavor_answers: Option<Vec<PlacementFlavorAnswer>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackNetworkInventory {
    pub agents: Option<Vec<NeutronAgentRecord>>,
    pub networks: Option<Vec<NeutronNetworkRecord>>,
    pub subnets: Option<Vec<NeutronSubnetRecord>>,
    pub routers: Option<Vec<NeutronRouterRecord>>,
    pub l3_agents: Option<Vec<NeutronL3AgentRecord>>,
    pub dhcp_agent_networks: Option<Vec<NeutronDhcpAgentNetworksRecord>>,
    pub floating_ips: Option<Vec<NeutronFloatingIpRecord>>,
    pub ip_availabilities: Option<Vec<NeutronSubnetAvailabilityRecord>>,
    pub security_group_count: Option<usize>,
    pub ports: Option<Vec<NeutronPortRecord>>,
    pub vpn_endpoint_group_count: Option<usize>,
    pub vpn_ike_policy_count: Option<usize>,
    pub vpn_ipsec_policy_count: Option<usize>,
    pub vpn_services: Option<Vec<NeutronVpnServiceRecord>>,
    pub vpn_connections: Option<Vec<NeutronVpnConnectionRecord>>,
    pub quotas: Option<Vec<NeutronQuotaRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackVolumeInventory {
    pub services: Option<Vec<CinderServiceRecord>>,
    pub pools: Option<Vec<CinderPoolRecord>>,
    pub volumes: Option<Vec<CinderVolumeRecord>>,
    pub snapshots: Option<Vec<CinderSnapshotRecord>>,
    pub backups: Option<Vec<CinderBackupRecord>>,
    pub limits: Option<Vec<CinderLimitsRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackImageInventory {
    pub images: Option<Vec<GlanceImageRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackBareMetalInventory {
    pub nodes: Option<Vec<IronicNodeRecord>>,
    pub conductors: Option<Vec<IronicConductorRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackOrchestrationInventory {
    pub stacks: Option<Vec<HeatStackRecord>>,
    pub engines: Option<Vec<HeatEngineRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackContainerInfraInventory {
    pub clusters: Option<Vec<MagnumClusterRecord>>,
    pub conductors: Option<Vec<MagnumConductorRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackSharedFileSystemsInventory {
    pub shares: Option<Vec<ManilaShareRecord>>,
    pub services: Option<Vec<ManilaServiceRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackLoadBalancerInventory {
    pub load_balancers: Option<Vec<OctaviaLoadBalancerRecord>>,
    pub pools: Option<Vec<OctaviaPoolRecord>>,
    pub amphorae: Option<Vec<OctaviaAmphoraRecord>>,
    pub listeners: Option<Vec<OctaviaListenerRecord>>,
    pub members: Option<Vec<OctaviaMemberRecord>>,
    pub rates: Option<Vec<OctaviaRates>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackDatabaseInventory {
    pub instances: Option<Vec<TroveInstanceRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackKeyManagerInventory {
    pub secret_count: Option<usize>,
    pub order_count: Option<usize>,
    pub container_count: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackObjectStoreInventory {
    pub containers: Option<Vec<SwiftContainerRecord>>,
    pub recon_servers: Option<Vec<SwiftReconServerRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackMetricInventory {
    pub status: Option<GnocchiStatusRecord>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackDnsInventory {
    pub zones: Option<Vec<DesignateZoneRecord>>,
    pub recordsets: Option<Vec<DesignateRecordsetRecord>>,
    pub services: Option<Vec<DesignateServiceRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackRatingInventory {
    pub rated: Option<Vec<RatingRowRecord>>,
    /// The regions the catalog lists the CloudKitty that was asked for, by name.
    pub regions: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackInventoryByService {
    pub identity: Option<OpenStackIdentityInventory>,
    pub compute: Option<OpenStackComputeInventory>,
    pub placement: Option<OpenStackPlacementInventory>,
    pub network: Option<OpenStackNetworkInventory>,
    pub volume: Option<OpenStackVolumeInventory>,
    pub image: Option<OpenStackImageInventory>,
    pub baremetal: Option<OpenStackBareMetalInventory>,
    pub orchestration: Option<OpenStackOrchestrationInventory>,
    pub container_infra: Option<OpenStackContainerInfraInventory>,
    pub rating: Option<OpenStackRatingInventory>,
    pub sharev2: Option<OpenStackSharedFileSystemsInventory>,
    pub load_balancer: Option<OpenStackLoadBalancerInventory>,
    pub database: Option<OpenStackDatabaseInventory>,
    pub key_manager: Option<OpenStackKeyManagerInventory>,
    pub object_store: Option<OpenStackObjectStoreInventory>,
    pub dns: Option<OpenStackDnsInventory>,
    pub gnocchi: Option<OpenStackMetricInventory>,
}

// =========================================================================
// Incremental Nova Instance Reader (`OpenStackInstanceReader.ts`)
// =========================================================================

pub const FULL_INSTANCE_READ_INTERVAL_IN_MS: i64 = 30 * 60_000;
pub const CHANGES_SINCE_OVERLAP_IN_MS: i64 = 2 * 60_000;

#[derive(Debug, Clone)]
pub struct OpenStackInstanceRead {
    pub servers: Vec<NovaServerRecord>,
    pub mode: OpenStackInstanceReadMode,
    pub is_own_project_only: bool,
}

pub(super) fn format_nova_utc(ms: i64) -> String {
    let dt = DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or_else(Utc::now);
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn to_changes_since(date: Option<&str>, now_ms: i64) -> String {
    let parsed = date.and_then(|d| {
        DateTime::parse_from_rfc2822(d)
            .ok()
            .map(|dt| dt.timestamp_millis())
            .or_else(|| parse_openstack_utc_ms(Some(d)))
    });
    let clock = parsed.unwrap_or(now_ms);
    format_nova_utc(clock - CHANGES_SINCE_OVERLAP_IN_MS)
}

pub(super) async fn list_servers(
    client: &OpenStackServiceClient,
    base_query: OpenStackQuery,
    is_own_project_only: bool,
) -> Result<(OpenStackListAnswer<NovaServerRecord>, bool), OpenStackTransportError> {
    let run = |own_only: bool| {
        let mut q = base_query.clone();
        if !own_only {
            q.push(("all_tenants".to_string(), OpenStackQueryValue::str("1")));
        }
        let options = OpenStackListOptions {
            read: "servers".to_string(),
            path: "/servers/detail".to_string(),
            key: "servers".to_string(),
            paging: OpenStackPaging::Links,
            query: q,
            id_field: None,
            url: None,
        };
        client.list_as(options, |server| to_nova_server(&server))
    };

    if is_own_project_only {
        return Ok((run(true).await?, true));
    }
    match run(false).await {
        Ok(ans) => Ok((ans, false)),
        Err(OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Refused,
            ..
        }) => Ok((run(true).await?, true)),
        Err(err) => Err(err),
    }
}

pub(super) fn apply_servers(
    servers: &mut HashMap<String, NovaServerRecord>,
    changed: Vec<NovaServerRecord>,
) {
    for server in changed {
        if matches!(server.status.as_deref(), Some("DELETED" | "SOFT_DELETED")) {
            servers.remove(&server.id);
            continue;
        }
        servers.insert(server.id.clone(), server);
    }
}

pub async fn read_openstack_instances(
    client: &OpenStackServiceClient,
    memory: &OpenStackCollectorMemory,
    state_key: &str,
    full_read_interval_in_ms: Option<i64>,
) -> Result<OpenStackInstanceRead, OpenStackTransportError> {
    let now = client.now();
    let state = memory.get_instance_state(state_key, now);
    let full_interval = full_read_interval_in_ms.unwrap_or(FULL_INSTANCE_READ_INTERVAL_IN_MS);

    let read_what_changed = |mut known: OpenStackInstanceState| async move {
        let (answer, own_only) = list_servers(
            client,
            vec![(
                "changes-since".to_string(),
                OpenStackQueryValue::str(known.cursor.clone()),
            )],
            known.is_own_project_only,
        )
        .await?;
        apply_servers(&mut known.servers, answer.items);
        known.cursor = to_changes_since(answer.date.as_deref(), now);
        known.is_own_project_only = own_only;
        known.last_used_at = now;
        let servers: Vec<NovaServerRecord> = known.servers.values().cloned().collect();
        memory.set_instance_state(state_key.to_string(), known);
        Ok(OpenStackInstanceRead {
            servers,
            mode: OpenStackInstanceReadMode::Incremental,
            is_own_project_only: own_only,
        })
    };

    if let Some(known) = state.as_ref() {
        if now - known.last_full_read_at < full_interval {
            return read_what_changed(known.clone()).await;
        }
    }

    let (answer, own_only) = match list_servers(client, Vec::new(), false).await {
        Ok(res) => res,
        Err(OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Failing,
            ..
        }) => {
            if let Some(known) = state {
                return read_what_changed(known).await;
            }
            return Err(OpenStackTransportError::Api {
                kind: OpenStackApiErrorKind::Failing,
                status: 500,
                url: format!("{}/servers/detail", client.base_url),
                message: format!("{} failed to list servers.", client.describe()),
            });
        }
        Err(err) => return Err(err),
    };

    let mut servers = HashMap::new();
    apply_servers(&mut servers, answer.items);
    let list: Vec<NovaServerRecord> = servers.values().cloned().collect();
    memory.set_instance_state(
        state_key.to_string(),
        OpenStackInstanceState {
            servers,
            last_full_read_at: now,
            cursor: to_changes_since(answer.date.as_deref(), now),
            is_own_project_only: own_only,
            last_used_at: now,
        },
    );
    Ok(OpenStackInstanceRead {
        servers: list,
        mode: OpenStackInstanceReadMode::Full,
        is_own_project_only: own_only,
    })
}

// =========================================================================
// Nova Instance Actions & OTLP ResourceLogs (`OpenStackInstanceActions.ts`)
// =========================================================================

pub const MAX_SERVERS_READ_PER_COLLECTION: usize = OPENSTACK_INSTANCE_ACTION_READS_PER_COLLECTION;
pub const MAX_ACTIONS_READ_PER_SERVER: usize = 10;
pub const MAX_SERVERS_LEFT_FOR_LATER: usize = OPENSTACK_INSTANCE_ACTION_READS_LEFT_FOR_LATER;
pub const MAX_ACTIONS_REMEMBERED: usize = 2_000;
pub const FIRST_READ_LOOKBACK_IN_MS: i64 = 15 * 60_000;

pub(super) fn step_of_action(action: &str) -> &str {
    match action {
        "stop" => "power_off",
        "start" => "power_on",
        "confirmResize" => "resize_confirm",
        "revertResize" => "resize_revert",
        "live-migration" => "live_migration",
        "createImage" => "snapshot",
        "createBackup" => "backup",
        "attach_volume" => "volume_attach",
        "detach_volume" => "volume_detach",
        "swap_volume" => "volume_swap",
        "attach_interface" => "interface_attach",
        "detach_interface" => "interface_detach",
        "shelveOffload" => "shelve_offload",
        other => other,
    }
}

#[derive(Debug, Clone)]
pub struct LeftForLater {
    pub id: String,
    pub since: String,
}

#[derive(Debug, Clone)]
pub(super) struct OpenStackInstanceActionState {
    cursor: String,
    later: Vec<LeftForLater>,
    said: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct OpenStackInstanceActionRead {
    pub notifications: Vec<Value>,
    pub servers_read: usize,
    pub servers_left_for_later: usize,
}

#[derive(Debug, Clone)]
pub struct NovaInstanceActionRecord {
    pub action: String,
    pub request_id: String,
    pub user_id: Option<String>,
    pub project_id: Option<String>,
    pub message: Option<String>,
    pub start_time: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NovaFailedStep {
    pub event: Option<String>,
    pub details: Option<String>,
}

pub fn to_nova_instance_action(item: &Value) -> Option<NovaInstanceActionRecord> {
    let action = json_to_non_empty_text(item.get("action"))?;
    let request_id = json_to_non_empty_text(item.get("request_id"))?;
    Some(NovaInstanceActionRecord {
        action,
        request_id,
        user_id: json_to_non_empty_text(item.get("user_id")),
        project_id: json_to_non_empty_text(item.get("project_id")),
        message: json_to_non_empty_text(item.get("message")),
        start_time: json_to_non_empty_text(item.get("start_time")),
        updated_at: json_to_non_empty_text(item.get("updated_at")),
    })
}

pub fn to_nova_failed_step(body: &Map<String, Value>) -> Option<NovaFailedStep> {
    let events = obj_ref(body.get("instanceAction"))
        .and_then(|a| a.get("events"))
        .and_then(Value::as_array)?;
    for event in events {
        let Some(res) = json_to_non_empty_text(event.get("result")) else {
            continue;
        };
        if res.eq_ignore_ascii_case("error") {
            return Some(NovaFailedStep {
                event: json_to_non_empty_text(event.get("event")),
                details: json_to_non_empty_text(event.get("details")),
            });
        }
    }
    None
}

pub(super) fn action_time(action: &NovaInstanceActionRecord) -> Option<i64> {
    parse_openstack_utc_ms(action.updated_at.as_deref())
        .or_else(|| parse_openstack_utc_ms(action.start_time.as_deref()))
}

pub(super) fn is_server_failed(server: &NovaServerRecord) -> bool {
    server.status.as_deref() == Some("ERROR")
}

pub fn choose_servers_to_read(
    servers: &[NovaServerRecord],
    since: &str,
    later: &[LeftForLater],
    limit: usize,
) -> (Vec<(NovaServerRecord, String)>, Vec<LeftForLater>) {
    let since_ms = parse_openstack_utc_ms(Some(since));
    let later_by_id: HashMap<&str, &str> = later
        .iter()
        .map(|l| (l.id.as_str(), l.since.as_str()))
        .collect();

    let mut due: Vec<(NovaServerRecord, String)> = Vec::new();
    for server in servers {
        if let Some(left_since) = later_by_id.get(server.id.as_str()) {
            due.push((server.clone(), (*left_since).to_string()));
        } else if let (Some(updated), Some(since_t)) = (
            parse_openstack_utc_ms(server.updated_at.as_deref()),
            since_ms,
        ) {
            if updated >= since_t {
                due.push((server.clone(), since.to_string()));
            }
        }
    }

    due.sort_by(|a, b| {
        let af = is_server_failed(&a.0);
        let bf = is_server_failed(&b.0);
        bf.cmp(&af).then_with(|| {
            let at = parse_openstack_utc_ms(a.0.updated_at.as_deref()).unwrap_or(0);
            let bt = parse_openstack_utc_ms(b.0.updated_at.as_deref()).unwrap_or(0);
            bt.cmp(&at)
        })
    });

    let split_at = limit.min(due.len());
    let rest = due.split_off(split_at);
    let left_over = rest
        .into_iter()
        .take(MAX_SERVERS_LEFT_FOR_LATER)
        .map(|(s, since)| LeftForLater { id: s.id, since })
        .collect();
    (due, left_over)
}

pub fn to_instance_action_notification(
    server: &NovaServerRecord,
    action: &NovaInstanceActionRecord,
    failed_step: Option<&NovaFailedStep>,
    fault_message: Option<&str>,
    has_failed: bool,
) -> Value {
    let failed = action.message.is_some() || has_failed;
    let step = step_of_action(&action.action);
    let reason: Option<String> = failed_step
        .and_then(|s| s.details.clone())
        .or_else(|| fault_message.map(ToString::to_string))
        .or_else(|| {
            failed_step
                .and_then(|s| s.event.as_deref())
                .map(|ev| format!("Nova's step {ev} failed."))
        });

    let mut data_obj = json!({
        "uuid": server.id,
        "display_name": server.name.as_deref().unwrap_or(""),
        "node": server.hypervisor_hostname.as_deref().unwrap_or(""),
        "tenant_id": action.project_id.as_deref().or(server.tenant_id.as_deref()).unwrap_or(""),
        "user_id": action.user_id.as_deref().unwrap_or(""),
        "request_id": action.request_id,
        "state": server.status.as_deref().unwrap_or("").to_ascii_lowercase(),
    });
    if failed {
        if let Some(reason_text) = reason {
            if let Some(obj) = data_obj.as_object_mut() {
                obj.insert(
                    "fault".to_string(),
                    json!({ "nova_object.data": { "exception_message": reason_text } }),
                );
            }
        }
    }

    json!({
        "message_id": format!(
            "{OPENSTACK_PROBE_ACTION_MESSAGE_PREFIX}{}/{}/{}",
            server.id,
            action.request_id,
            if failed { "failed" } else { "done" }
        ),
        "event_type": format!("instance.{step}.{}", if failed { "error" } else { "end" }),
        "priority": if failed { "ERROR" } else { "INFO" },
        "publisher_id": "nova-api",
        "timestamp": action.updated_at.as_deref().or(action.start_time.as_deref()).unwrap_or(""),
        "payload": {
            "nova_object.data": data_obj,
        }
    })
}

pub(super) fn is_action_answer(err: &OpenStackTransportError) -> bool {
    matches!(
        err,
        OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Refused | OpenStackApiErrorKind::Absent,
            ..
        }
    )
}

pub(super) async fn read_failed_step(
    client: &OpenStackServiceClient,
    server_id: &str,
    request_id: &str,
) -> Result<Option<NovaFailedStep>, OpenStackTransportError> {
    let path = format!(
        "/servers/{}/os-instance-actions/{}",
        encode_uri_component(server_id),
        encode_uri_component(request_id)
    );
    match client
        .get(OpenStackGetOptions {
            read: "an instance's failed action".to_string(),
            path: Some(path),
            ..Default::default()
        })
        .await
    {
        Ok(ans) => Ok(to_nova_failed_step(&ans.body)),
        Err(err) if is_action_answer(&err) => Ok(None),
        Err(err) => Err(err),
    }
}

pub(super) async fn read_server_actions(
    client: &OpenStackServiceClient,
    server: &NovaServerRecord,
    since: &str,
    can_ask_for_changes: bool,
    said: &mut HashSet<String>,
    said_order: &mut Vec<String>,
    notifications: &mut Vec<Value>,
) -> Result<(), OpenStackTransportError> {
    let query = if can_ask_for_changes {
        vec![("changes-since".to_string(), OpenStackQueryValue::str(since))]
    } else {
        Vec::new()
    };
    let answer = match client
        .list(OpenStackListOptions {
            read: "an instance's actions".to_string(),
            path: format!(
                "/servers/{}/os-instance-actions",
                encode_uri_component(&server.id)
            ),
            key: "instanceActions".to_string(),
            paging: OpenStackPaging::None,
            query,
            id_field: Some("request_id".to_string()),
            url: None,
        })
        .await
    {
        Ok(ans) => ans,
        Err(err) if is_action_answer(&err) => return Ok(()),
        Err(err) => return Err(err),
    };

    let since_time = parse_openstack_utc_ms(Some(since));
    let mut actions: Vec<NovaInstanceActionRecord> = answer
        .items
        .iter()
        .filter_map(to_nova_instance_action)
        .filter(|a| match (action_time(a), since_time) {
            (Some(t), Some(s)) => t >= s,
            _ => false,
        })
        .collect();

    actions.sort_by_key(|a| action_time(a).unwrap_or(0));
    if actions.len() > MAX_ACTIONS_READ_PER_SERVER {
        let drain = actions.len() - MAX_ACTIONS_READ_PER_SERVER;
        actions.drain(0..drain);
    }

    let newest_idx = actions.len().checked_sub(1);
    let has_failed_at = |idx: usize, action: &NovaInstanceActionRecord| -> bool {
        action.message.is_some()
            || (Some(idx) == newest_idx && is_server_failed(server) && server.task_state.is_none())
    };
    let newest_failure_idx = actions
        .iter()
        .enumerate()
        .filter(|(i, a)| has_failed_at(*i, a))
        .map(|(i, _)| i)
        .next_back();

    for (idx, action) in actions.iter().enumerate() {
        let failed = has_failed_at(idx, action);
        let key = format!(
            "{}/{}/{}",
            server.id,
            action.request_id,
            if failed { "failed" } else { "done" }
        );
        if said.contains(&key) {
            continue;
        }
        if !failed && server.task_state.is_some() {
            continue;
        }

        let failed_step = if action.message.is_some() {
            read_failed_step(client, &server.id, &action.request_id).await?
        } else {
            None
        };
        let fault_message = if Some(idx) == newest_failure_idx {
            server.fault_message.as_deref()
        } else {
            None
        };

        notifications.push(to_instance_action_notification(
            server,
            action,
            failed_step.as_ref(),
            fault_message,
            failed,
        ));
        if said.insert(key.clone()) {
            said_order.push(key);
        }
    }

    Ok(())
}

pub async fn read_openstack_instance_actions(
    client: &OpenStackServiceClient,
    memory: &OpenStackCollectorMemory,
    state_key: &str,
    servers: &[NovaServerRecord],
    can_ask_for_changes: bool,
    next_cursor: Option<&str>,
) -> Result<OpenStackInstanceActionRead, OpenStackTransportError> {
    let now = client.now();
    let state = memory
        .recall::<OpenStackInstanceActionState>(state_key, INSTANCE_STATE_IDLE_TIMEOUT_IN_MS, now)
        .unwrap_or_else(|| OpenStackInstanceActionState {
            cursor: format_nova_utc(now - FIRST_READ_LOOKBACK_IN_MS),
            later: Vec::new(),
            said: Vec::new(),
        });

    let (to_read, mut later) = choose_servers_to_read(
        servers,
        &state.cursor,
        &state.later,
        MAX_SERVERS_READ_PER_COLLECTION,
    );

    let mut notifications = Vec::new();
    let mut said: HashSet<String> = state.said.iter().cloned().collect();
    let mut said_order: Vec<String> = state.said;
    let mut servers_read = 0usize;

    for (idx, (server, since)) in to_read.iter().enumerate() {
        match read_server_actions(
            client,
            server,
            since,
            can_ask_for_changes,
            &mut said,
            &mut said_order,
            &mut notifications,
        )
        .await
        {
            Ok(()) => servers_read += 1,
            Err(
                OpenStackTransportError::BudgetExceeded(_) | OpenStackTransportError::Api { .. },
            ) => {
                for (left_server, left_since) in &to_read[idx..] {
                    later.push(LeftForLater {
                        id: left_server.id.clone(),
                        since: left_since.clone(),
                    });
                }
                break;
            }
            Err(err) => return Err(err),
        }
    }

    if later.len() > MAX_SERVERS_LEFT_FOR_LATER {
        later.truncate(MAX_SERVERS_LEFT_FOR_LATER);
    }
    if said_order.len() > MAX_ACTIONS_REMEMBERED {
        let drop = said_order.len() - MAX_ACTIONS_REMEMBERED;
        said_order.drain(0..drop);
    }
    let servers_left_for_later = later.len();

    memory.remember(
        state_key.to_string(),
        OpenStackInstanceActionState {
            cursor: next_cursor
                .map(ToString::to_string)
                .unwrap_or_else(|| format_nova_utc(now - CHANGES_SINCE_OVERLAP_IN_MS)),
            later,
            said: said_order,
        },
        now,
    );

    Ok(OpenStackInstanceActionRead {
        notifications,
        servers_read,
        servers_left_for_later,
    })
}

/// Builds OTLP/JSON `resourceLogs` from region-grouped Nova instance action notifications
/// (`buildOpenStackInstanceActionLogs`).
pub fn build_openstack_instance_action_logs(
    by_region: &[(String, Vec<Value>)],
    scope_version: &str,
    now_ms: i64,
) -> Vec<Value> {
    let mut resource_logs = Vec::new();
    for (region_name, notifications) in by_region {
        if notifications.is_empty() {
            continue;
        }
        let log_records: Vec<Value> = notifications
            .iter()
            .map(|notif| {
                let failed = notif.get("priority").and_then(Value::as_str) == Some("ERROR");
                let at_ms = parse_openstack_utc_ms(notif.get("timestamp").and_then(Value::as_str))
                    .unwrap_or(now_ms);
                let nanos = (at_ms as i128).saturating_mul(1_000_000);
                json!({
                    "timeUnixNano": nanos.to_string(),
                    "severityNumber": if failed { 17 } else { 9 },
                    "severityText": if failed { "ERROR" } else { "INFO" },
                    "body": { "stringValue": notif.to_string() },
                })
            })
            .collect();
        resource_logs.push(json!({
            "resource": {
                "attributes": [{
                    "key": "openstack.region.name",
                    "value": { "stringValue": region_name }
                }]
            },
            "scopeLogs": [{
                "scope": {
                    "name": "oneuptime-probe-openstack",
                    "version": scope_version,
                },
                "logRecords": log_records,
            }]
        }));
    }
    resource_logs
}

#[cfg(test)]
mod action_step_tests {
    use super::*;

    #[test]
    fn step_of_action_maps_all_known_nova_actions_and_passes_others_through() {
        for (input, expected) in [
            ("stop", "power_off"),
            ("start", "power_on"),
            ("confirmResize", "resize_confirm"),
            ("revertResize", "resize_revert"),
            ("live-migration", "live_migration"),
            ("createImage", "snapshot"),
            ("createBackup", "backup"),
            ("attach_volume", "volume_attach"),
            ("detach_volume", "volume_detach"),
            ("swap_volume", "volume_swap"),
            ("attach_interface", "interface_attach"),
            ("detach_interface", "interface_detach"),
            ("shelveOffload", "shelve_offload"),
            ("reboot", "reboot"),
        ] {
            assert_eq!(step_of_action(input), expected);
        }

        assert!(is_action_answer(&OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Refused,
            status: 403,
            url: "https://nova/servers/1/os-instance-actions".to_string(),
            message: "forbidden".to_string(),
        }));
        assert!(is_action_answer(&OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Absent,
            status: 404,
            url: "https://nova/servers/1/os-instance-actions".to_string(),
            message: "not found".to_string(),
        }));
        assert!(!is_action_answer(&OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Failing,
            status: 500,
            url: "https://nova/servers/1/os-instance-actions".to_string(),
            message: "boom".to_string(),
        }));
        assert!(!is_action_answer(
            &OpenStackTransportError::RequestTimedOut("timed out".to_string())
        ));
    }
}
