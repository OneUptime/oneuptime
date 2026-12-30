//! The monitors at the sites of a project (`Monitor.siteId`), as the health of a site counts them
//! (`crate::network_site_rollup::monitors`), and what a site's Overview asks about its own:
//!
//! - `/network-site/{id}/monitor-health`: how many are how, and which are not operational.
//!
//! The answers have only what whoever asks may read: no monitors for who may read none.

use super::fleet::HealthCounts;
use super::reads::{
    answer, any_of, flag_in, id_in, ids_in, text_in, total_in, MonitorStatus, ProjectReads,
    StatusHealth, Statuses,
};
use super::site_hierarchy::those_at_or_below;
use super::{assert_can_read, auth_project_request, parse_uuid};
use crate::network_site_rollup::monitors::vote_columns;
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::Json;
use ou_db_pg::{NamedSql, PgRow};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// The most monitors that are not operational one answer names.
const MONITORS_NAMED: usize = 100;

const MONITOR_COUNT: NamedSql<'static> = ("COUNT(*)::bigint", "monitorCount");

/// Monitors at one site that are alike, and stand for devices at the same sites.
pub(super) struct MonitorBucket {
    pub site_id: String,
    /// Where the devices are that they stand for: a site that counts one of those does not count
    /// them too.
    pub device_sites: Vec<String>,
    pub health: HealthCounts,
}

impl MonitorBucket {
    fn of(row: &PgRow, statuses: &Statuses) -> Result<Option<Self>, DomainError> {
        let Some(site_id) = id_in(row, "siteId") else {
            return Ok(None);
        };
        let health = status_now(row, statuses).map(MonitorStatus::health);
        let count = total_in(row, MONITOR_COUNT.1)?;
        Ok(Some(Self {
            site_id,
            device_sites: ids_in(row, "deviceSiteIds"),
            health: HealthCounts::of_monitors(health, count),
        }))
    }
}

/// The status that monitors have now: nothing checks one that a maintenance event holds.
fn status_now<'a>(monitors: &PgRow, statuses: &'a Statuses) -> Option<&'a MonitorStatus> {
    if flag_in(monitors, "isInMaintenance") == Some(true) {
        return None;
    }
    statuses.get(&id_in(monitors, "monitorStatusId")?)
}

/// The monitors at `sites`, or at any site, grouped by what `vote_columns` says of them, by their
/// site and by `columns`.
async fn grouped(
    reads: &ProjectReads,
    sites: Option<&[String]>,
    columns: &[NamedSql<'_>],
) -> Result<Vec<PgRow>, DomainError> {
    if !reads.may_read("Monitor") {
        return Ok(Vec::new());
    }
    let sites = match sites {
        Some(sites) => any_of(sites.iter().cloned()),
        None => json!({ "_type": "NotNull" }),
    };
    let votes = vote_columns("t0");
    let votes = votes.iter().map(|(sql, name)| (sql.as_str(), *name));
    let site = (r#"t0."siteId""#, "siteId");
    let group_by: Vec<NamedSql<'_>> = votes.chain([site]).chain(columns.iter().copied()).collect();
    let query = json!({ "siteId": sites, "isArchived": false });
    reads
        .groups("Monitor", query, &group_by, &[MONITOR_COUNT], &[site.1])
        .await
}

/// The monitors at `sites`, or at any site, by their site and how they are.
pub(super) async fn monitors_by_site(
    reads: &ProjectReads,
    sites: Option<&[String]>,
    statuses: &Statuses,
) -> Result<Vec<MonitorBucket>, DomainError> {
    let groups = grouped(reads, sites, &[]).await?;
    groups
        .iter()
        .filter_map(|group| MonitorBucket::of(group, statuses).transpose())
        .collect()
}

/// The monitors at a site.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct MonitorHealth {
    monitor_stats: HealthCounts,
    /// Those that are not operational, the worst first.
    not_operational: Vec<UnhealthyMonitor>,
    /// There are more of those.
    is_truncated: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UnhealthyMonitor {
    id: String,
    name: String,
    current_monitor_status: MonitorStatus,
}

/// `POST /network-site/{networkSiteId}/monitor-health`.
pub(super) async fn network_site_monitor_health(
    State(state): State<Arc<CoreDomainState>>,
    Path(site): Path<String>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let site = parse_uuid(&site, "Invalid networkSiteId.")?;
    let (project_id, props, _) =
        auth_project_request(&state, &headers, query, &body, false).await?;
    assert_can_read("NetworkSite", &props)?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(MonitorHealth::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    answer(health_of_monitors(&reads, &site).await?)
}

async fn health_of_monitors(
    reads: &ProjectReads,
    site: &str,
) -> Result<MonitorHealth, DomainError> {
    let asked = [site.to_string()];
    let each = [(r#"t0."_id""#, "_id"), (r#"t0."name""#, "name")];
    let monitors = grouped(reads, Some(&asked), &each).await?;
    let device_sites = monitors.iter().flat_map(|row| ids_in(row, "deviceSiteIds"));
    let counted = those_at_or_below(reads, site, device_sites.collect()).await?;
    let statuses = reads.statuses().await?;
    let mut health = MonitorHealth::default();
    for row in &monitors {
        let device_sites = ids_in(row, "deviceSiteIds");
        if device_sites.iter().any(|site| counted.contains(site)) {
            continue;
        }
        let status = status_now(row, &statuses);
        let state = status.map(MonitorStatus::health);
        health
            .monitor_stats
            .add(HealthCounts::of_monitors(state, 1));
        let (Some(id), Some(status)) = (id_in(row, "_id"), status) else {
            continue;
        };
        if status.health() != StatusHealth::Operational {
            health.not_operational.push(UnhealthyMonitor {
                id,
                name: text_in(row, "name").unwrap_or_default(),
                current_monitor_status: status.clone(),
            });
        }
    }
    let worst_first = |a: &UnhealthyMonitor, b: &UnhealthyMonitor| {
        let of = |monitor: &UnhealthyMonitor| {
            let status = &monitor.current_monitor_status;
            (status.health(), status.priority)
        };
        of(b).cmp(&of(a)).then_with(|| a.name.cmp(&b.name))
    };
    health.not_operational.sort_by(worst_first);
    health.is_truncated = health.not_operational.len() > MONITORS_NAMED;
    health.not_operational.truncate(MONITORS_NAMED);
    Ok(health)
}
