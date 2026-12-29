//! The network devices of a project by how they are, counted by PostgreSQL (Node's
//! `DeviceHealthAggregation`): a fleet of any size is a few rows, and no number is of a part of
//! it.

use super::reads::{
    any_of, flag_in, id_in, text_in, total_in, MonitorStatus, ProjectReads, StatusHealth,
};
use crate::network_site_rollup::{
    health_columns, is_monitor_backed, DeviceHealthGroup, Reachability,
};
use crate::DomainError;
use ou_db_pg::{NamedSql, PgRow};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

const DEVICE_COUNT: NamedSql<'static> = ("COUNT(*)::bigint", "deviceCount");

/// How many devices, or monitors, are how (`DeviceHealthCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(super) struct HealthCounts {
    pub total: i64,
    /// Devices that do not answer, monitors that are offline.
    pub down: i64,
    /// Devices that answer with some of their ports down, monitors in any other status that is
    /// not operational.
    pub degraded: i64,
    pub healthy: i64,
    /// Nothing says how they are now.
    pub unknown: i64,
}

impl HealthCounts {
    /// `count` monitors that are as `health` says, or that nothing says anything of.
    pub(super) fn of_monitors(health: Option<StatusHealth>, count: i64) -> Self {
        let mut counts = Self {
            total: count,
            ..Self::default()
        };
        let state = match health {
            Some(StatusHealth::Offline) => &mut counts.down,
            Some(StatusHealth::Degraded) => &mut counts.degraded,
            Some(StatusHealth::Operational) => &mut counts.healthy,
            None => &mut counts.unknown,
        };
        *state = count;
        counts
    }

    pub(super) fn add(&mut self, other: Self) {
        self.total += other.total;
        self.down += other.down;
        self.degraded += other.degraded;
        self.healthy += other.healthy;
        self.unknown += other.unknown;
    }
}

/// Devices that nothing which judges a device tells apart.
pub(super) struct Bucket {
    /// Where they are, when the devices were read by site.
    pub site_id: Option<String>,
    devices: DeviceHealthGroup,
}

impl Bucket {
    fn of(row: &PgRow) -> Result<Self, DomainError> {
        Ok(Self {
            site_id: id_in(row, "siteId"),
            devices: DeviceHealthGroup {
                monitor_status_id: id_in(row, "monitorStatusId")
                    .and_then(|id| Uuid::parse_str(&id).ok()),
                monitoring_method: text_in(row, "monitoringMethod"),
                is_reachable: flag_in(row, "isReachable"),
                has_down_interfaces: flag_in(row, "hasDownInterfaces") == Some(true),
                device_count: total_in(row, DEVICE_COUNT.1)?,
            },
        })
    }

    pub(super) fn count(&self) -> i64 {
        self.devices.device_count
    }

    /// Whether the devices answer: those that take their status from a monitor unless it is the
    /// offline one, any other as its last poll found it.
    pub(super) fn reachability(&self, statuses: &HashMap<String, MonitorStatus>) -> Reachability {
        if is_monitor_backed(self.devices.monitoring_method.as_deref()) {
            let status = self.devices.monitor_status_id;
            return match status.and_then(|id| statuses.get(&id.to_string())) {
                Some(status) if status.is_offline_state => Reachability::Down,
                Some(_) => Reachability::Up,
                None => Reachability::Pending,
            };
        }
        Reachability::found_by_polls(self.devices.is_reachable)
    }

    /// The devices by how they are: those that answer with a port down are degraded.
    pub(super) fn health(&self, statuses: &HashMap<String, MonitorStatus>) -> HealthCounts {
        let mut counts = HealthCounts {
            total: self.count(),
            ..HealthCounts::default()
        };
        let state = match self.reachability(statuses) {
            Reachability::Pending => &mut counts.unknown,
            Reachability::Down => &mut counts.down,
            Reachability::Up if self.devices.has_down_interfaces => &mut counts.degraded,
            Reachability::Up => &mut counts.healthy,
        };
        *state = self.devices.device_count;
        counts
    }
}

/// The devices of `query` that are not archived, by what judges their health and by what
/// `also_by` says, each group with what `also` adds up of it.
async fn grouped(
    reads: &ProjectReads,
    mut query: Value,
    also_by: NamedSql<'_>,
    also: &[NamedSql<'_>],
) -> Result<Vec<PgRow>, DomainError> {
    // Archived devices are out of service: they keep their site, and count nowhere.
    query["isArchived"] = Value::Bool(false);
    let judged_by = health_columns("t0");
    let mut group_by: Vec<NamedSql<'_>> = judged_by
        .iter()
        .map(|(sql, name)| (sql.as_str(), *name))
        .collect();
    group_by.push(also_by);
    let mut select = vec![DEVICE_COUNT];
    select.extend(also);
    reads
        .groups("NetworkDevice", query, &group_by, &select, &[also_by.1])
        .await
}

/// The devices at `sites`, or at any site, by their site and how they are.
pub(super) async fn devices_by_site(
    reads: &ProjectReads,
    sites: Option<&[String]>,
) -> Result<Vec<Bucket>, DomainError> {
    let sites = match sites {
        Some(sites) => any_of(sites.iter().cloned()),
        None => json!({ "_type": "NotNull" }),
    };
    let by_site = (r#"t0."siteId""#, "siteId");
    grouped(reads, json!({ "siteId": sites }), by_site, &[])
        .await?
        .iter()
        .map(Bucket::of)
        .collect()
}

/// A project's devices, all of them, counted once (`DeviceFleetScan`).
#[derive(Default)]
pub(super) struct Fleet {
    pub buckets: Vec<Bucket>,
    /// The devices by their last poll alone.
    pub polled_up: i64,
    pub polled_down: i64,
    pub not_polled: i64,
    pub interfaces_down: i64,
    pub without_site: i64,
    /// Devices that answer a ping while the read of their details fails.
    pub snmp_failing: i64,
    /// How many devices each vendor made, in the order PostgreSQL gives the names; an empty name
    /// for those nothing has said a vendor of.
    pub vendors: Vec<(String, i64)>,
}

impl Fleet {
    pub(super) fn total(&self) -> i64 {
        self.buckets.iter().map(Bucket::count).sum()
    }
}

pub(super) async fn fleet(reads: &ProjectReads) -> Result<Fleet, DomainError> {
    let vendor = (r#"COALESCE(NULLIF(TRIM(t0."vendor"), ''), '')"#, "vendor");
    let also = [
        (
            r#"COALESCE(SUM(t0."interfacesDown"), 0)::bigint"#,
            "interfacesDownTotal",
        ),
        (
            r#"COUNT(*) FILTER (WHERE t0."siteId" IS NULL)::bigint"#,
            "devicesWithoutSite",
        ),
        (
            r#"COUNT(*) FILTER (WHERE t0."isReachable" = true AND t0."isSnmpReachable" = false)::bigint"#,
            "snmpFailing",
        ),
    ];
    let mut fleet = Fleet::default();
    for row in grouped(reads, json!({}), vendor, &also).await? {
        let bucket = Bucket::of(&row)?;
        let count = bucket.count();
        match bucket.devices.is_reachable {
            Some(true) => fleet.polled_up += count,
            Some(false) => fleet.polled_down += count,
            None => fleet.not_polled += count,
        }
        fleet.interfaces_down += total_in(&row, "interfacesDownTotal")?;
        fleet.without_site += total_in(&row, "devicesWithoutSite")?;
        fleet.snmp_failing += total_in(&row, "snmpFailing")?;
        let vendor = text_in(&row, "vendor").unwrap_or_default();
        match fleet.vendors.last_mut() {
            Some((name, devices)) if *name == vendor => *devices += count,
            _ => fleet.vendors.push((vendor, count)),
        }
        fleet.buckets.push(bucket);
    }
    Ok(fleet)
}
