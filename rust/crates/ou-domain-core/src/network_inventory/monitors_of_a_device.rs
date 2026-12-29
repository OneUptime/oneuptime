//! What a device's Overview and Monitors tab ask about monitors, beside those made for the device
//! or tied to it (Node's `NetworkDeviceWatchingMonitorsAPI` and `UntiedDeviceMonitors`):
//!
//! - `/network-device/{id}/watching-monitors`: the ids of the Network Device monitors that watch
//!   it. The page reads the monitors by them;
//! - `/network-device/{id}/untied-monitors`: the monitors that check its address and are of no
//!   device, each with what its probes see at that address.
//!
//! What a monitor checks is in its steps, so OneUptime itself looks for them. The answer has only
//! what whoever asks may read.

use super::{
    assert_can_read, assert_can_see, auth_project_request, id_of_path, json, parse_uuid, rbac, Arc,
    Bytes, CoreDomainState, DomainError, HashMap, HashSet, HeaderMap, InteractionProps, Json, Path,
    PgPool, Query, Row, Serialize, State, Uuid, Value,
};
use crate::device_address_scope::AmbiguousAddress;
use crate::monitor_lifecycle::{DEVICE_ADDRESS_MONITOR_TYPES, DEVICE_URL_MONITOR_TYPES};
use crate::monitors_probes::{
    bare_host, devices_at, monitor_checked_host, probes_of, seen_from_probes, SeenFromProbes,
};
use crate::openstack_across_products::escape_like;

/// The most monitors that are looked at for a device's address (`UNTIED_MONITORS_READ_LIMIT`).
const UNTIED_MONITORS_READ_LIMIT: usize = 100;

/// A monitor that checks a device's address and is of no device (`UntiedDeviceMonitor`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UntiedMonitor {
    monitor_id: Uuid,
    name: String,
    monitor_type: String,
    #[serde(flatten)]
    seen: SeenOfDevice,
}

/// What a monitor's probes see of a device at the address it checks (`UntiedMonitorMatch`).
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "match", rename_all_fields = "camelCase")]
enum SeenOfDevice {
    /// It: the monitor can be tied to it.
    ThisDevice,
    /// It and others, which they cannot tell apart.
    CannotTellApart {
        ambiguous_reason: AmbiguousAddress,
        other_device_ids: Vec<Uuid>,
    },
    /// Nothing says where they look, and it is in a site.
    ProbesInNoSite,
}

impl SeenOfDevice {
    /// What `seen` says of `device`, none when it is not what they see. Of the other devices only
    /// those in `may_name` are named.
    fn of(device: Uuid, seen: &SeenFromProbes, may_name: &HashSet<Uuid>) -> Option<Self> {
        match seen {
            SeenFromProbes::Device(id) => (*id == device).then_some(Self::ThisDevice),
            SeenFromProbes::MaybeOneInASite(id) => (*id == device).then_some(Self::ProbesInNoSite),
            SeenFromProbes::Ambiguous(ids, reason) => {
                let others = ids.iter().filter(|id| may_name.contains(*id));
                ids.contains(&device).then(|| Self::CannotTellApart {
                    ambiguous_reason: *reason,
                    other_device_ids: others.copied().collect(),
                })
            }
            SeenFromProbes::None => None,
        }
    }
}

/// The device a page is of, once whoever asks may see it and may read monitors.
struct AskedDevice {
    id: Uuid,
    address: String,
    project: Uuid,
    project_id: String,
    props: InteractionProps,
}

impl AskedDevice {
    async fn of(
        state: &CoreDomainState,
        device_id: &str,
        headers: &HeaderMap,
        query: HashMap<String, String>,
        body: &Bytes,
    ) -> Result<Self, DomainError> {
        let id = parse_uuid(device_id, "Invalid networkDeviceId.")?;
        let (project_id, props, _) =
            auth_project_request(state, headers, query, body, false).await?;
        assert_can_see(
            state,
            "NetworkDevice",
            &id,
            &project_id,
            &props,
            "This network device does not exist.",
        )
        .await?;
        assert_can_read("Monitor", &props)?;
        let device = state.store.get_network_device(&project_id, &id).await?;
        let device =
            device.ok_or_else(|| DomainError::NotFound("Network device not found.".to_string()))?;
        Ok(Self {
            id: id_of_path(&id)?,
            address: device.ip_address,
            project: id_of_path(&project_id)?,
            project_id,
            props,
        })
    }

    /// Those of `ids`, records of `table`, that whoever asks may read.
    async fn readable(
        &self,
        state: &CoreDomainState,
        table: &str,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, DomainError> {
        rbac::filter_visible_ids_if_permitted(state, table, &self.project_id, &self.props, ids)
            .await
    }
}

fn failed(error: sqlx::Error) -> DomainError {
    DomainError::Internal(format!(
        "The monitors of a network device could not be read: {error}"
    ))
}

pub(super) async fn network_device_watching_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let device = AskedDevice::of(&state, &device_id, &headers, query, &body).await?;
    let mut watching = match state.store.pg_pool() {
        Some(pool) => monitors_watching(pool, &device).await.map_err(failed)?,
        None => Vec::new(),
    };
    let readable = device.readable(&state, "Monitor", &watching).await?;
    watching.retain(|id| readable.contains(id));
    Ok(Json(json!({ "monitorIds": watching })))
}

pub(super) async fn network_device_untied_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let device = AskedDevice::of(&state, &device_id, &headers, query, &body).await?;
    let (monitors, has_more) = match state.store.pg_pool() {
        Some(pool) => untied_monitors(&state, pool, &device).await?,
        None => (Vec::new(), false),
    };
    Ok(Json(json!({ "monitors": monitors, "hasMore": has_more })))
}

/// The Network Device monitors that watch the device, made by a person or by an alert policy: the
/// database itself keeps `MonitorNetworkDevice` by the devices that their steps name.
async fn monitors_watching(pool: &PgPool, device: &AskedDevice) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "monitorId" FROM "MonitorNetworkDevice"
           WHERE "projectId" = $1 AND "networkDeviceId" = $2 AND "deletedAt" IS NULL
           ORDER BY "monitorId""#,
    )
    .bind(device.project)
    .bind(device.id)
    .fetch_all(pool)
    .await
}

/// The monitors that check the device's address and are of no device, by name, and whether there
/// are more than were looked at (`UntiedDeviceMonitors.findFor`).
async fn untied_monitors(
    state: &CoreDomainState,
    pool: &PgPool,
    device: &AskedDevice,
) -> Result<(Vec<UntiedMonitor>, bool), DomainError> {
    let host = bare_host(&device.address);
    if host.is_empty() {
        return Ok((Vec::new(), false));
    }
    let (mut monitors, has_more) = monitors_checking(pool, device.project, &host)
        .await
        .map_err(failed)?;
    let ids: Vec<Uuid> = monitors.iter().map(|monitor| monitor.id).collect();
    let may_read = device.readable(state, "Monitor", &ids).await?;
    monitors.retain(|monitor| may_read.contains(&monitor.id));
    if monitors.is_empty() {
        return Ok((Vec::new(), has_more));
    }

    let ids: Vec<Uuid> = monitors.iter().map(|monitor| monitor.id).collect();
    let mut probes = probes_of(pool, device.project, &ids)
        .await
        .map_err(failed)?;
    let there = devices_at(pool, device.project, &host)
        .await
        .map_err(failed)?;
    let mut others: Vec<Uuid> = there.iter().map(|device| device.id).collect();
    others.retain(|id| *id != device.id);
    let may_name = device.readable(state, "NetworkDevice", &others).await?;

    // Monitors on the same probes see the same, so each set of probes is looked at once.
    let mut seen_by: HashMap<Vec<Uuid>, Option<SeenOfDevice>> = HashMap::new();
    let mut untied = Vec::new();
    for monitor in monitors {
        let probes = probes.remove(&monitor.id).unwrap_or_default();
        let seen = match seen_by.get(&probes) {
            Some(seen) => seen.clone(),
            None => {
                let seen = seen_from_probes(pool, device.project, &there, &probes)
                    .await
                    .map_err(failed)?;
                let seen = SeenOfDevice::of(device.id, &seen, &may_name);
                seen_by.insert(probes, seen.clone());
                seen
            }
        };
        untied.extend(seen.map(|seen| UntiedMonitor {
            monitor_id: monitor.id,
            name: monitor.name,
            monitor_type: monitor.monitor_type,
            seen,
        }));
    }
    Ok((untied, has_more))
}

/// A monitor that checks an address and is of no device.
struct AddressMonitor {
    id: Uuid,
    name: String,
    monitor_type: String,
}

/// The project's monitors that check `host` and are of no device, by name, and whether more hold
/// it in their steps than were looked at.
async fn monitors_checking(
    pool: &PgPool,
    project: Uuid,
    host: &str,
) -> Result<(Vec<AddressMonitor>, bool), sqlx::Error> {
    // `10.0.0.5` is in the steps of a monitor of `10.0.0.50` too: what each checks is read below.
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "monitorType", "monitorSteps" FROM "Monitor"
           WHERE "projectId" = $1 AND "monitorType" = ANY($2) AND "deletedAt" IS NULL
             AND "networkDeviceId" IS NULL AND "autoProvisionedNetworkDeviceId" IS NULL
             AND CAST("monitorSteps" AS text) ILIKE $3
           ORDER BY "name" ASC, "_id" ASC
           LIMIT $4"#,
    )
    .bind(project)
    .bind([DEVICE_ADDRESS_MONITOR_TYPES, DEVICE_URL_MONITOR_TYPES].concat())
    .bind(format!("%{}%", escape_like(host)))
    .bind(UNTIED_MONITORS_READ_LIMIT as i64 + 1)
    .fetch_all(pool)
    .await?;
    let mut monitors = Vec::new();
    for row in rows.iter().take(UNTIED_MONITORS_READ_LIMIT) {
        let monitor_type: String = row.try_get("monitorType")?;
        let steps: Option<Value> = row.try_get("monitorSteps")?;
        let checked = monitor_checked_host(&monitor_type, steps.as_ref());
        if checked.is_some_and(|checked| checked.eq_ignore_ascii_case(host)) {
            monitors.push(AddressMonitor {
                id: row.try_get("_id")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                monitor_type,
            });
        }
    }
    Ok((monitors, rows.len() > UNTIED_MONITORS_READ_LIMIT))
}
