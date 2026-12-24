//! A project's network in numbers (Node's `NetworkSummary`): the strips above the lists of its
//! devices and of its sites, the devices at each site, and the Network overview.

use super::fleet::{fleet, Fleet};
use super::reads::{
    answer, any_of, count_in, flag_in, id_in, text_in, total_in, MonitorStatus, ProjectReads, Rows,
    Statuses,
};
use super::site_hierarchy::type_name;
use super::{assert_can_read, auth_project_request, now_of};
use crate::network_site_rollup::{
    is_monitor_backed, reachability_by_polls, LastPolls, Reachability,
};
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::PgRow;
use ou_kubernetes::js_builtins::locale_compare_default;
use ou_model_hooks::line_items::read_date;
use serde::Serialize;
use serde_json::{json, Value};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// How many rows a "needs attention" list shows.
const ATTENTION_LIST_LIMIT: usize = 8;
const VENDOR_LIST_LIMIT: usize = 6;

/// The strip above the devices.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceSummary {
    devices_up: i64,
    devices_down: i64,
    devices_pending: i64,
    interfaces_down: i64,
    total_devices: i64,
    devices_without_site: i64,
}

impl DeviceSummary {
    fn of(fleet: &Fleet) -> Self {
        Self {
            devices_up: fleet.polled_up,
            devices_down: fleet.polled_down,
            devices_pending: fleet.not_polled,
            interfaces_down: fleet.interfaces_down,
            total_devices: fleet.total(),
            devices_without_site: fleet.without_site,
        }
    }
}

/// `POST /network-device/summary`.
pub(super) async fn network_device_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkDevice", &props)?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(DeviceSummary::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    answer(DeviceSummary::of(&fleet(&reads, now_of(&state)).await?))
}

/// The strip above the sites.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct SiteSummary {
    #[serde(flatten)]
    sites: SiteTally,
    devices_without_site: i64,
    /// The statuses the unhealthy sites have, which the page filters its list by.
    unhealthy_status_ids: Vec<String>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct SiteTally {
    total_sites: i64,
    unhealthy_sites: i64,
    sites_with_no_data: i64,
}

/// How many sites have which status, and none.
async fn sites_by_status(reads: &ProjectReads) -> Result<Vec<(Option<String>, i64)>, DomainError> {
    let status = (r#"t0."currentMonitorStatusId""#, "monitorStatusId");
    let count = ("COUNT(*)::bigint", "siteCount");
    let groups = reads
        .groups("NetworkSite", json!({}), &[status], &[count], &[status.1])
        .await?;
    groups
        .iter()
        .map(|group| Ok((id_in(group, status.1), total_in(group, count.1)?)))
        .collect()
}

/// The sites by how they are. One whose status was deleted since says as little as one without
/// any.
fn tally_sites(sites: &[(Option<String>, i64)], statuses: &Statuses) -> (SiteTally, Vec<String>) {
    let mut tally = SiteTally::default();
    let mut unhealthy = Vec::new();
    for (status, count) in sites {
        tally.total_sites += count;
        match status.as_ref().and_then(|id| statuses.get(id)) {
            None => tally.sites_with_no_data += count,
            Some(status) if status.is_operational_state => {}
            Some(status) => {
                tally.unhealthy_sites += count;
                unhealthy.push(status.id.clone());
            }
        }
    }
    (tally, unhealthy)
}

/// `POST /network-site/summary`.
pub(super) async fn network_site_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkSite", &props)?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(SiteSummary::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    let statuses = reads.statuses().await?;
    let (sites, unhealthy_status_ids) = tally_sites(&sites_by_status(&reads).await?, &statuses);
    answer(SiteSummary {
        sites,
        devices_without_site: fleet(&reads, now_of(&state)).await?.without_site,
        unhealthy_status_ids,
    })
}

/// `POST /network-site/device-counts`: how many devices each site has, for the sites that have
/// any.
pub(super) async fn network_site_device_counts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkDevice", &props)?;
    let Some(pool) = state.store.pg_pool() else {
        return Ok(Json(json!({ "counts": [] })));
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    let site = (r#"t0."siteId""#, "siteId");
    let count = ("COUNT(*)::bigint", "deviceCount");
    let at_a_site = json!({ "isArchived": false, "siteId": { "_type": "NotNull" } });
    let counts = reads
        .groups("NetworkDevice", at_a_site, &[site], &[count], &[site.1])
        .await?
        .iter()
        .map(|group| {
            Ok(json!({
                "siteId": id_in(group, site.1),
                "deviceCount": total_in(group, count.1)?,
            }))
        })
        .collect::<Result<Vec<Value>, DomainError>>()?;
    Ok(Json(json!({ "counts": counts })))
}

/// The Network overview.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Overview {
    fleet: FleetTally,
    site_count: i64,
    unhealthy_site_count: i64,
    endpoint_count: u64,
    vendors: Vec<VendorCount>,
    attention_devices: Vec<AttentionDevice>,
    attention_sites: Vec<AttentionSite>,
}

/// The devices as their status pills say they are.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct FleetTally {
    total: i64,
    up: i64,
    down: i64,
    pending: i64,
    interfaces_down: i64,
    snmp_failing: i64,
}

#[derive(Serialize)]
struct VendorCount {
    vendor: String,
    count: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AttentionDevice {
    #[serde(rename = "_id")]
    id: String,
    name: String,
    last_seen_at: Option<String>,
    interfaces_down: i64,
    is_down: bool,
    /// Its status is its monitor's, so it has no last poll to tell of.
    is_monitor_backed: bool,
    /// It answers, but the read of its details fails: the ports it shows are those of a while
    /// ago.
    is_snmp_failing: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AttentionSite {
    #[serde(rename = "_id")]
    id: String,
    name: String,
    site_type: String,
    status_name: Option<String>,
    status_color: Option<String>,
}

/// `POST /network-device/overview`.
pub(super) async fn network_device_overview(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkDevice", &props)?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(Overview::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    let now = now_of(&state);
    let statuses = reads.statuses().await?;
    // Two reads at a time: a page is not to hold more of the pool than that.
    let ((devices, sites, endpoint_count), (attention_devices, attention_sites)) = tokio::try_join!(
        async {
            Ok::<_, DomainError>((
                fleet(&reads, now).await?,
                sites_by_status(&reads).await?,
                reads.count("NetworkEndpoint", json!({})).await?,
            ))
        },
        async {
            Ok((
                devices_needing_attention(&reads, &statuses, now).await?,
                sites_needing_attention(&reads, &statuses).await?,
            ))
        }
    )?;
    let (tally, _) = tally_sites(&sites, &statuses);
    answer(Overview {
        fleet: tally_fleet(&devices, &statuses, now),
        site_count: tally.total_sites,
        unhealthy_site_count: tally.unhealthy_sites,
        endpoint_count,
        vendors: top_vendors(&devices.vendors),
        attention_devices,
        attention_sites,
    })
}

fn tally_fleet(fleet: &Fleet, statuses: &Statuses, now: DateTime<Utc>) -> FleetTally {
    let mut tally = FleetTally {
        total: fleet.total(),
        interfaces_down: fleet.interfaces_down,
        snmp_failing: fleet.snmp_failing,
        ..FleetTally::default()
    };
    for bucket in &fleet.buckets {
        let state = match bucket.reachability(statuses, now) {
            Reachability::Up => &mut tally.up,
            Reachability::Down => &mut tally.down,
            Reachability::Pending => &mut tally.pending,
        };
        *state += bucket.count();
    }
    tally
}

/// The vendors most devices are of. Those of no known vendor are one more, "Unknown", and stand
/// where that name does among equals.
fn top_vendors(vendors: &[(String, i64)]) -> Vec<VendorCount> {
    let mut vendors: Vec<&(String, i64)> = vendors.iter().collect();
    vendors.sort_by_key(|(_, count)| Reverse(*count));
    let mut top: Vec<VendorCount> = vendors
        .into_iter()
        .take(VENDOR_LIST_LIMIT)
        .map(|(vendor, count)| VendorCount {
            vendor: match vendor.as_str() {
                "" => "Unknown".to_string(),
                vendor => vendor.to_string(),
            },
            count: *count,
        })
        .collect();
    top.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| locale_compare_default(&a.vendor, &b.vendor))
    });
    top
}

/// A device as the "needs attention" list judges it.
struct Candidate {
    id: String,
    name: String,
    seen_at: Option<DateTime<Utc>>,
    interfaces_down: i64,
    is_monitor_backed: bool,
    is_snmp_reachable: Option<bool>,
    reachability: Reachability,
}

impl Candidate {
    fn of(row: &PgRow, statuses: &Statuses, now: DateTime<Utc>) -> Option<Self> {
        let is_monitor_backed = is_monitor_backed(text_in(row, "monitoringMethod").as_deref());
        let seen_at = read_date(row.get("lastSeenAt"));
        let reachability = if is_monitor_backed {
            let status = id_in(row, "currentMonitorStatusId");
            match status.and_then(|id| statuses.get(&id)) {
                Some(status) if status.is_offline_state => Reachability::Down,
                Some(_) => Reachability::Up,
                None => Reachability::Pending,
            }
        } else {
            let polls = LastPolls {
                is_reachable: flag_in(row, "isReachable"),
                polled_at: read_date(row.get("lastPolledAt")),
                seen_at,
                interval_in_minutes: row.get("pollingIntervalInMinutes").and_then(Value::as_f64),
            };
            reachability_by_polls(polls, now)
        };
        Some(Self {
            id: id_in(row, "_id")?,
            name: text_in(row, "name").unwrap_or_default(),
            seen_at,
            interfaces_down: count_in(row, "interfacesDown").unwrap_or(0),
            is_monitor_backed,
            is_snmp_reachable: flag_in(row, "isSnmpReachable"),
            reachability,
        })
    }

    fn is_down(&self) -> bool {
        self.reachability == Reachability::Down
    }

    fn is_snmp_failing(&self) -> bool {
        !self.is_monitor_backed
            && self.is_snmp_reachable == Some(false)
            && self.reachability == Reachability::Up
    }
}

/// The devices worth the next click, the worst first: those that do not answer, the longest
/// silent of them first, then those whose details can no longer be read, then those with ports
/// down, the most ports first. A device that was never polled is being set up, and is none of
/// them.
///
/// PostgreSQL finds the candidates, as many of each kind as the list shows; what the pages say
/// of a device decides.
async fn devices_needing_attention(
    reads: &ProjectReads,
    statuses: &Statuses,
    now: DateTime<Utc>,
) -> Result<Vec<AttentionDevice>, DomainError> {
    let candidates = |mut query: Value, sort: Value| async move {
        query["isArchived"] = Value::Bool(false);
        let select = json!({
            "_id": true,
            "name": true,
            "isReachable": true,
            "isSnmpReachable": true,
            "lastPolledAt": true,
            "lastSeenAt": true,
            "pollingIntervalInMinutes": true,
            "monitoringMethod": true,
            "interfacesDown": true,
            "currentMonitorStatusId": true,
        });
        let rows = Rows {
            sort,
            limit: ATTENTION_LIST_LIMIT as u32,
            ..Rows::of(query, select)
        };
        let rows = reads.rows("NetworkDevice", rows).await?;
        let candidates = rows
            .iter()
            .filter_map(|row| Candidate::of(row, statuses, now));
        Ok::<Vec<Candidate>, DomainError>(candidates.collect())
    };
    // Apart from the others: an ascending order puts those that never answered last, where the
    // limit would cut off the most alarming ones.
    let never_answered = json!({ "isReachable": false, "lastSeenAt": { "_type": "IsNull" } });
    let silent = json!({ "isReachable": false, "lastSeenAt": { "_type": "NotNull" } });
    let mut down = candidates(never_answered, Value::Null).await?;
    down.extend(candidates(silent, json!({ "lastSeenAt": "ASC" })).await?);
    let offline: Vec<String> = statuses
        .values()
        .filter(|status| status.is_offline_state)
        .map(|status| status.id.clone())
        .collect();
    if !offline.is_empty() {
        let by_monitor = json!({
            "monitoringMethod": "Monitor",
            "currentMonitorStatusId": any_of(offline),
        });
        down.extend(candidates(by_monitor, json!({ "lastSeenAt": "ASC" })).await?);
    }
    let unread = json!({ "isReachable": true, "isSnmpReachable": false });
    let snmp_failing = candidates(unread, json!({ "lastSnmpSeenAt": "ASC" })).await?;
    // Not those above: their ports are as the last read that worked found them.
    let ports_down = json!({
        "isReachable": true,
        "isSnmpReachable": { "_type": "EqualToOrNull", "value": true },
        "interfacesDown": { "_type": "GreaterThan", "value": 0 },
    });
    let degraded = candidates(ports_down, json!({ "interfacesDown": "DESC" })).await?;

    down.retain(Candidate::is_down);
    down.sort_by_key(|device| device.seen_at.map_or(0, |seen| seen.timestamp_millis()));
    let mut listed = HashSet::new();
    let attention = down
        .into_iter()
        .chain(snmp_failing.into_iter().filter(Candidate::is_snmp_failing))
        .chain(
            degraded
                .into_iter()
                .filter(|device| device.reachability == Reachability::Up),
        )
        .filter(|device| listed.insert(device.id.clone()))
        .take(ATTENTION_LIST_LIMIT)
        .map(|device| AttentionDevice {
            is_down: device.is_down(),
            is_snmp_failing: device.is_snmp_failing(),
            id: device.id,
            name: device.name,
            last_seen_at: device
                .seen_at
                .map(|seen| seen.to_rfc3339_opts(SecondsFormat::Millis, true)),
            interfaces_down: device.interfaces_down,
            is_monitor_backed: device.is_monitor_backed,
        });
    Ok(attention.collect())
}

/// The sites whose devices roll up to a status that is not the operational one, by name.
async fn sites_needing_attention(
    reads: &ProjectReads,
    statuses: &Statuses,
) -> Result<Vec<AttentionSite>, DomainError> {
    let unhealthy = |status: &&MonitorStatus| !status.is_operational_state;
    let unhealthy: Vec<String> = statuses
        .values()
        .filter(unhealthy)
        .map(|status| status.id.clone())
        .collect();
    if unhealthy.is_empty() {
        return Ok(Vec::new());
    }
    let query = json!({ "currentMonitorStatusId": any_of(unhealthy) });
    let select = json!({
        "_id": true,
        "name": true,
        "networkSiteType": { "name": true },
        "siteType": true,
        "currentMonitorStatusId": true,
    });
    let rows = Rows {
        sort: json!({ "name": "ASC" }),
        limit: ATTENTION_LIST_LIMIT as u32,
        ..Rows::of(query, select)
    };
    let rows = reads.rows("NetworkSite", rows).await?;
    let sites = rows.iter().filter_map(|row| {
        let status = id_in(row, "currentMonitorStatusId").and_then(|id| statuses.get(&id));
        Some(AttentionSite {
            id: id_in(row, "_id")?,
            name: text_in(row, "name").unwrap_or_default(),
            site_type: type_name(row),
            status_name: status.map(|status| status.name.clone()),
            status_color: status.and_then(|status| status.color.clone()),
        })
    });
    Ok(sites.collect())
}
