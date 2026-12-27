//! OneUptime's own probes among the sources of network flows (`ProbeOwnTraffic.ts`,
//! `ProbeJobReader.ts`, `OneUptimeProbeAddresses.ts`). A probe that polls a network looks like a
//! scan of it: a port scan or a sweep from a probe's address is held to what that probe is set to
//! do, destination by destination. What cannot be read is reported as anyone's, never set aside.

use super::rows;
use super::statements::{self, TelemetryScanWindow};
use chrono::{DateTime, Duration, Utc};
use futures::stream::{self, StreamExt};
use ou_db_ch::ClickHouseClient;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::network_device_hydration::{load_snmp_devices, InheritedSnmpCredentials};
use ou_security::log_parsers::client_address_trust::{
    get_security_address_scope, NetworkAddressBlock, SecurityAddressScope,
};
use ou_security::normalized_event::NormalizedEvent;
use ou_security::telemetry_signals::flow::{
    build_network_sweep_event, build_port_scan_event, FlowWindow, NetworkSweepRow, PortScanRow,
};
use ou_security::telemetry_signals::probe_flow::{
    build_probe_network_sweep_event, build_probe_port_scan_event, split_probe_port_scan,
    split_probe_sweep, OneUptimeProbeKind, ProbeFlowIdentity, ProbeScanDestination,
    ProbeSweepDestination, ProbeTrafficSplit,
};
use ou_security::telemetry_signals::probe_job::{
    canonical_network_address, device_poll_target, discovery_scan_range,
    is_discovery_scan_in_window, monitor_targets, ProbeJob, ProbeJobDiscoveryScan,
    PROBE_JOB_MONITOR_TYPES,
};
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

/// A probe that checked in this long before the window may have sent its flows.
const PROBE_ALIVE_GRACE_IN_MINUTES: i64 = 15;
const MAX_PROBES_READ: i64 = 1000;
/// The probe addresses a read of flows names.
const MAX_PROBE_SOURCE_ADDRESSES: usize = 2000;
/// The destinations of one scan or sweep read again.
const MAX_PROBE_DESTINATIONS_READ: usize = 20_000;
/// Those one read expects in all.
const MAX_PROBE_DESTINATIONS_PER_READ: i64 = 100_000;
const MAX_PROBE_INTERFACE_ADDRESSES: usize = 64;
const MAX_PROBE_JOB_DEVICES: i64 = 50_000;
const MAX_PROBE_JOB_DISCOVERY_SCANS: i64 = 1000;
const MAX_PROBE_JOB_MONITORS: i64 = 10_000;
const MAX_PROBE_JOB_NAMES_RESOLVED: usize = 100;
const NAMES_RESOLVED_AT_ONCE: usize = 20;
const NAME_LOOKUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// A probe and the addresses it connects from (`OneUptimeProbe`).
#[derive(Debug, Clone, PartialEq)]
struct OneUptimeProbe {
    identity: ProbeFlowIdentity,
    last_alive: Option<DateTime<Utc>>,
    addresses: Vec<String>,
}

fn push_once(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

/// The addresses of a probe's network interfaces, as it reported them: "10.0.0.5/24, fd00::5".
pub(crate) fn interface_addresses(text: &str) -> Vec<String> {
    let mut read: Vec<String> = Vec::new();
    for entry in text.split(',').map(str::trim) {
        let address = entry.split_once('/').map_or(entry, |(address, _)| address);
        let Some(address) = canonical_network_address(address) else {
            continue;
        };
        // One that names no machine on the network is no source of its flows.
        if get_security_address_scope(&address)
            .is_some_and(|scope| scope != SecurityAddressScope::Local)
        {
            push_once(&mut read, address);
        }
    }
    read.truncate(MAX_PROBE_INTERFACE_ADDRESSES);
    read
}

async fn read_probes(
    pool: &PgPool,
    project_id: Option<Uuid>,
) -> Result<Vec<OneUptimeProbe>, sqlx::Error> {
    let of_project = r#"SELECT "_id", "name", "egressIpAddress", "interfaceIpAddresses", "lastAlive"
        FROM "Probe" WHERE "projectId" = $1 AND "deletedAt" IS NULL
          AND ("egressIpAddress" IS NOT NULL OR "interfaceIpAddresses" IS NOT NULL)
        ORDER BY "createdAt" DESC LIMIT $2"#;
    // A server's own probe is known by the address it checks in from alone.
    let global = r#"SELECT "_id", "name", "egressIpAddress", NULL::text AS "interfaceIpAddresses", "lastAlive"
        FROM "Probe" WHERE $1::uuid IS NULL AND "isGlobalProbe" = true AND "deletedAt" IS NULL
          AND "egressIpAddress" IS NOT NULL
        ORDER BY "createdAt" DESC LIMIT $2"#;
    let found = sqlx::query(if project_id.is_some() {
        of_project
    } else {
        global
    })
    .bind(project_id)
    .bind(MAX_PROBES_READ)
    .fetch_all(pool)
    .await?;
    Ok(found
        .iter()
        .filter_map(|row| {
            let text = |column: &str| {
                row.try_get::<Option<String>, _>(column)
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            };
            let mut addresses: Vec<String> = Vec::new();
            for address in canonical_network_address(&text("egressIpAddress"))
                .into_iter()
                .chain(interface_addresses(&text("interfaceIpAddresses")))
            {
                push_once(&mut addresses, address);
            }
            (!addresses.is_empty()).then(|| OneUptimeProbe {
                identity: ProbeFlowIdentity {
                    kind: if project_id.is_some() {
                        OneUptimeProbeKind::Project
                    } else {
                        OneUptimeProbeKind::Global
                    },
                    probe_id: row
                        .try_get::<Uuid, _>("_id")
                        .map(|id| id.to_string())
                        .unwrap_or_default(),
                    name: text("name"),
                },
                last_alive: row
                    .try_get::<Option<DateTime<Utc>>, _>("lastAlive")
                    .ok()
                    .flatten(),
                addresses,
            })
        })
        .collect())
}

/// OneUptime Cloud's probes, by the addresses `IP_WHITELIST` says they check from
/// (`getOneUptimeCloud`).
fn oneuptime_cloud(ip_whitelist: &str) -> Option<OneUptimeProbe> {
    let mut addresses: Vec<String> = Vec::new();
    for entry in ip_whitelist
        .split([',', ' '])
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
    {
        if let Some(block) = NetworkAddressBlock::parse(entry) {
            push_once(&mut addresses, block.text);
        }
    }
    (!addresses.is_empty()).then(|| OneUptimeProbe {
        identity: ProbeFlowIdentity {
            kind: OneUptimeProbeKind::OneUptimeCloud,
            probe_id: String::new(),
            name: "OneUptime Cloud".to_string(),
        },
        last_alive: None,
        addresses,
    })
}

/// The probes whose flows a window can hold, by address (`ProbeFlowSources`).
#[derive(Debug, Default)]
pub struct ProbeSources {
    probes: Vec<OneUptimeProbe>,
    /// Each single address, in order, with the probes that connect from it.
    by_address: Vec<(String, Vec<usize>)>,
    ranges: Vec<(NetworkAddressBlock, usize)>,
    global_probe_ids: Vec<String>,
}

impl ProbeSources {
    fn new(probes: Vec<OneUptimeProbe>, global_probe_ids: Vec<String>) -> Self {
        let mut by_address: Vec<(String, Vec<usize>)> = Vec::new();
        let mut ranges = Vec::new();
        for (index, probe) in probes.iter().enumerate() {
            for block in probe
                .addresses
                .iter()
                .filter_map(|address| NetworkAddressBlock::parse(address))
            {
                let whole = if block.family == 4 { 32 } else { 128 };
                if block.prefix_length != whole {
                    ranges.push((block, index));
                    continue;
                }
                match by_address
                    .iter_mut()
                    .find(|(address, _)| *address == block.text)
                {
                    Some((_, of)) => {
                        if !of.contains(&index) {
                            of.push(index);
                        }
                    }
                    None => by_address.push((block.text, vec![index])),
                }
            }
        }
        by_address.truncate(MAX_PROBE_SOURCE_ADDRESSES);
        Self {
            probes,
            by_address,
            ranges,
            global_probe_ids,
        }
    }

    /// The addresses a read of flows sets apart.
    pub fn addresses(&self) -> Vec<String> {
        self.by_address
            .iter()
            .map(|(address, _)| address.clone())
            .collect()
    }

    /// The probes that connect from an address.
    fn find(&self, address: &str) -> Vec<usize> {
        let Some(address) = canonical_network_address(address) else {
            return Vec::new();
        };
        if let Some((_, of)) = self.by_address.iter().find(|(known, _)| *known == address) {
            return of.clone();
        }
        let mut found: Vec<usize> = self
            .ranges
            .iter()
            .filter(|(block, _)| block.contains(&address))
            .map(|(_, index)| *index)
            .collect();
        found.dedup();
        found
    }

    /// The probes whose work a flow from these can be; OneUptime Cloud's address is any of the
    /// server's probes'.
    fn job_probe_ids(&self, probes: &[usize]) -> Vec<Uuid> {
        let mut ids: BTreeSet<&str> = BTreeSet::new();
        for probe in probes.iter().filter_map(|index| self.probes.get(*index)) {
            match probe.identity.kind {
                OneUptimeProbeKind::OneUptimeCloud => {
                    ids.extend(self.global_probe_ids.iter().map(String::as_str));
                }
                _ => {
                    ids.insert(&probe.identity.probe_id);
                }
            }
        }
        ids.into_iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect()
    }
}

/// The probes a window's flows can come from (`ProbeOwnTraffic.readSources`). When they cannot be
/// read nothing is set aside as theirs.
pub async fn read_sources(
    pool: &PgPool,
    ip_whitelist: &str,
    project_id: Uuid,
    window: &FlowWindow,
) -> ProbeSources {
    let read = async {
        Ok::<_, sqlx::Error>((
            read_probes(pool, Some(project_id)).await?,
            read_probes(pool, None).await?,
        ))
    }
    .await;
    let (own, global) = match read {
        Ok(read) => read,
        Err(error) => {
            tracing::warn!(%project_id, error = %error, "ProbeOwnTraffic: could not read OneUptime's own probes; nothing in this window is set aside as theirs");
            return ProbeSources::default();
        }
    };
    let global_probe_ids = global
        .iter()
        .map(|probe| probe.identity.probe_id.clone())
        .collect();
    let alive_since = window.from - Duration::minutes(PROBE_ALIVE_GRACE_IN_MINUTES);
    let probes = own
        .into_iter()
        .chain(global)
        .chain(oneuptime_cloud(ip_whitelist))
        .filter(|probe| {
            probe.identity.kind == OneUptimeProbeKind::OneUptimeCloud
                || probe.last_alive.is_some_and(|at| at >= alive_since)
        })
        .collect();
    ProbeSources::new(probes, global_probe_ids)
}

/// What probes are set to do in a project (`ProbeJobReader.read`).
async fn read_job(
    pool: &PgPool,
    secrets: &KeySecrets,
    project_id: Uuid,
    probe_ids: &[Uuid],
    window: &FlowWindow,
) -> Result<ProbeJob, sqlx::Error> {
    let mut job = ProbeJob::default();
    if probe_ids.is_empty() {
        return Ok(job);
    }
    let polled: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "probeId" = ANY($2) AND "isPollingEnabled" = true
             AND "hostname" IS NOT NULL AND "deletedAt" IS NULL
             AND COALESCE("monitoringMethod", 'Probe') <> 'Monitor'
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(probe_ids)
    .bind(MAX_PROBE_JOB_DEVICES)
    .fetch_all(pool)
    .await?;
    let devices = load_snmp_devices(pool, secrets, &polled).await?;
    let credentials = InheritedSnmpCredentials::load(pool, secrets, devices.values()).await?;
    for device in polled.iter().filter_map(|id| devices.get(id)) {
        if let Some(target) = device_poll_target(&device.hostname, credentials.port_of(device)) {
            job.add_target(&target);
        }
    }
    let scans = sqlx::query(
        r#"SELECT "cidr", "status", "startedAt", "completedAt", "isSnmpEnabled",
                  "isNetbiosLookupEnabled", "snmpConfigs", "snmpPort"::bigint AS "snmpPort"
           FROM "NetworkDeviceDiscoveryScan"
           WHERE "projectId" = $1 AND "probeId" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(probe_ids)
    .bind(MAX_PROBE_JOB_DISCOVERY_SCANS)
    .fetch_all(pool)
    .await?;
    for row in &scans {
        let scan = ProbeJobDiscoveryScan {
            cidr: row
                .try_get::<Option<String>, _>("cidr")
                .ok()
                .flatten()
                .unwrap_or_default(),
            status: row
                .try_get::<Option<String>, _>("status")
                .ok()
                .flatten()
                .unwrap_or_default(),
            started_at: row.try_get("startedAt").ok().flatten(),
            completed_at: row.try_get("completedAt").ok().flatten(),
            is_snmp_enabled: row.try_get("isSnmpEnabled").ok().flatten(),
            is_netbios_lookup_enabled: row
                .try_get::<Option<bool>, _>("isNetbiosLookupEnabled")
                .ok()
                .flatten()
                .unwrap_or(false),
            snmp_configs: row
                .try_get::<Option<Value>, _>("snmpConfigs")
                .ok()
                .flatten(),
            snmp_port: row.try_get("snmpPort").ok().flatten(),
        };
        if is_discovery_scan_in_window(&scan, window.from, window.to) {
            if let Some(range) = discovery_scan_range(&scan) {
                job.add_range(range);
            }
        }
    }
    let monitors = sqlx::query(
        r#"SELECT DISTINCT ON (m."_id") m."monitorType", m."monitorSteps"
           FROM "MonitorProbe" p JOIN "Monitor" m ON m."_id" = p."monitorId"
           WHERE p."projectId" = $1 AND p."probeId" = ANY($2) AND p."isEnabled" = true
             AND p."deletedAt" IS NULL AND m."deletedAt" IS NULL AND m."projectId" = $1
             AND m."isArchived" = false AND m."disableActiveMonitoring" = false
             AND m."disableActiveMonitoringBecauseOfManualIncident" = false
             AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
             AND m."monitorType" = ANY($3)
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(probe_ids)
    .bind(PROBE_JOB_MONITOR_TYPES.map(str::to_string).to_vec())
    .bind(MAX_PROBE_JOB_MONITORS)
    .fetch_all(pool)
    .await?;
    for monitor in &monitors {
        let monitor_type: Option<String> = monitor.try_get("monitorType").ok().flatten();
        let steps: Option<Value> = monitor.try_get("monitorSteps").ok().flatten();
        if let (Some(monitor_type), Some(steps)) = (monitor_type, steps) {
            for target in monitor_targets(&monitor_type, &steps) {
                job.add_target(&target);
            }
        }
    }
    resolve_names(&mut job).await;
    Ok(job)
}

/// The addresses the job's names resolve to: a flow rarely names its destination.
async fn resolve_names(job: &mut ProbeJob) {
    let mut names = job.names();
    names.truncate(MAX_PROBE_JOB_NAMES_RESOLVED);
    let resolved: Vec<(String, Vec<String>)> = stream::iter(names)
        .map(|name| async move {
            let lookup = async {
                let found = tokio::net::lookup_host((name.as_str(), 0)).await.ok()?;
                Some(found.map(|at| at.ip().to_string()).collect::<Vec<_>>())
            };
            let addresses = tokio::time::timeout(NAME_LOOKUP_TIMEOUT, lookup)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
            (name, addresses)
        })
        .buffer_unordered(NAMES_RESOLVED_AT_ONCE)
        .collect()
        .await;
    for (name, addresses) in resolved {
        job.add_resolved_addresses(&name, &addresses);
    }
}

/// What a probe's sweeps and port scans reached, by their keys.
#[derive(Debug, Default)]
struct Destinations {
    scans: HashMap<String, Vec<ProbeScanDestination>>,
    sweeps: HashMap<String, Vec<ProbeSweepDestination>>,
    rows: u64,
}

/// The scans and sweeps to read again, a read of about a hundred thousand destinations each
/// (`planProbeDestinationReads`).
fn plan_reads<'a>(
    scans: &[&'a PortScanRow],
    sweeps: &[&'a NetworkSweepRow],
) -> Vec<(Vec<&'a PortScanRow>, Vec<&'a NetworkSweepRow>)> {
    let mut plans: Vec<(Vec<&PortScanRow>, Vec<&NetworkSweepRow>)> = Vec::new();
    let mut planned = 0;
    let most = i64::try_from(MAX_PROBE_DESTINATIONS_READ).unwrap_or(i64::MAX);
    let mut place = |plans: &mut Vec<(Vec<&'a PortScanRow>, Vec<&'a NetworkSweepRow>)>,
                     destinations: i64| {
        let expected = destinations.clamp(1, most);
        if plans.is_empty() || planned + expected > MAX_PROBE_DESTINATIONS_PER_READ {
            plans.push((Vec::new(), Vec::new()));
            planned = 0;
        }
        planned += expected;
    };
    for scan in scans {
        place(&mut plans, scan.ports);
        if let Some(plan) = plans.last_mut() {
            plan.0.push(scan);
        }
    }
    for sweep in sweeps {
        place(&mut plans, sweep.hosts);
        if let Some(plan) = plans.last_mut() {
            plan.1.push(sweep);
        }
    }
    plans
}

async fn read_destinations(
    clickhouse: &ClickHouseClient,
    window: &TelemetryScanWindow,
    scans: &[&PortScanRow],
    sweeps: &[&NetworkSweepRow],
) -> Destinations {
    let mut read = Destinations::default();
    for (scans, sweeps) in plan_reads(scans, sweeps) {
        let Some(statement) = statements::probe_destinations(
            clickhouse.database(),
            window,
            &sweeps,
            &scans,
            MAX_PROBE_DESTINATIONS_READ,
        ) else {
            continue;
        };
        let found = match clickhouse
            .query_statement_json_values(&statement, &statements::settings())
            .await
        {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(project_id = %window.project_id, error = %error, "ProbeOwnTraffic: could not read again what {} port scan(s) and {} sweep(s) from OneUptime's own probes' addresses reached; they are reported as anyone's", scans.len(), sweeps.len());
                continue;
            }
        };
        for scan in scans {
            read.scans
                .insert(statements::scan_key(&scan.src_ip, &scan.dst_ip), Vec::new());
        }
        for sweep in sweeps {
            read.sweeps.insert(
                statements::sweep_key(&sweep.src_ip, sweep.dst_port),
                Vec::new(),
            );
        }
        read.rows += found.len() as u64;
        for row in &found {
            let src_ip = rows::text(row, "srcIp");
            let dst_name = rows::text(row, "dstName");
            let dst_port = rows::whole(row, "dstPort");
            let dst_ip = rows::text(row, "dstIp");
            let protocol = rows::whole(row, "protocol");
            if rows::text(row, "examined") == "sweep" {
                if let Some(reached) = read
                    .sweeps
                    .get_mut(&statements::sweep_key(&src_ip, dst_port))
                {
                    reached.push(ProbeSweepDestination {
                        dst_ip,
                        dst_name,
                        protocol,
                    });
                }
            } else if let Some(reached) =
                read.scans.get_mut(&statements::scan_key(&src_ip, &dst_ip))
            {
                reached.push(ProbeScanDestination {
                    dst_port,
                    dst_name,
                    protocol,
                });
            }
        }
    }
    read
}

/// A scan or a sweep, the probe it came from and what that probe is set to do: `None` when that
/// could not be read.
struct Check<'a, R> {
    row: &'a R,
    probe: Option<ProbeFlowIdentity>,
    job: Option<ProbeJob>,
}

impl<R> Check<'_, R> {
    fn is_read_again(&self) -> bool {
        self.probe.is_some() && self.job.as_ref().is_some_and(|job| !job.is_empty())
    }
}

/// Reads what the probes behind an address are set to do, once per set of probes
/// (`ProbeJobCache`).
struct Jobs<'a> {
    pool: &'a PgPool,
    secrets: KeySecrets,
    project_id: Uuid,
    window: FlowWindow,
    sources: &'a ProbeSources,
    read: HashMap<Vec<Uuid>, Option<ProbeJob>>,
}

impl Jobs<'_> {
    async fn check<'r, R>(&mut self, row: &'r R, src_ip: &str) -> Check<'r, R> {
        let probes = self.sources.find(src_ip);
        let Some(first) = probes
            .first()
            .and_then(|index| self.sources.probes.get(*index))
        else {
            return Check {
                row,
                probe: None,
                job: None,
            };
        };
        let ids = self.sources.job_probe_ids(&probes);
        if !self.read.contains_key(&ids) {
            let read = read_job(
                self.pool,
                &self.secrets,
                self.project_id,
                &ids,
                &self.window,
            );
            let job = match read.await {
                Ok(job) => Some(job),
                Err(error) => {
                    tracing::warn!(project_id = %self.project_id, error = %error, "ProbeOwnTraffic: could not read what {} probe(s) are set to do; their scans and sweeps are reported as anyone's", ids.len());
                    None
                }
            };
            self.read.insert(ids.clone(), job);
        }
        Check {
            row,
            probe: Some(first.identity.clone()),
            job: self.read.get(&ids).cloned().flatten(),
        }
    }
}

fn split_scan(check: &Check<'_, PortScanRow>, read: &Destinations) -> Option<ProbeTrafficSplit> {
    let (row, job) = (check.row, check.job.as_ref()?);
    if job.is_empty() {
        let mut sample = row.sample_ports.clone();
        sample.sort_unstable();
        return Some(ProbeTrafficSplit {
            other: row.ports,
            sample_other: sample.iter().take(10).map(i64::to_string).collect(),
            ..ProbeTrafficSplit::default()
        });
    }
    let reached = read
        .scans
        .get(&statements::scan_key(&row.src_ip, &row.dst_ip))?;
    Some(split_probe_port_scan(
        row,
        reached,
        reached.len() >= MAX_PROBE_DESTINATIONS_READ,
        job,
    ))
}

fn split_sweep(
    check: &Check<'_, NetworkSweepRow>,
    read: &Destinations,
) -> Option<ProbeTrafficSplit> {
    let (row, job) = (check.row, check.job.as_ref()?);
    if job.is_empty() {
        let mut sample = row.sample_hosts.clone();
        sample.sort_unstable();
        sample.truncate(10);
        return Some(ProbeTrafficSplit {
            other: row.hosts,
            sample_other: sample,
            ..ProbeTrafficSplit::default()
        });
    }
    let reached = read
        .sweeps
        .get(&statements::sweep_key(&row.src_ip, row.dst_port))?;
    Some(split_probe_sweep(
        row,
        reached,
        reached.len() >= MAX_PROBE_DESTINATIONS_READ,
        job,
    ))
}

/// The events of a window's port scans and sweeps (`ProbeOwnTraffic.examine`), and how many rows
/// were read again for them.
pub async fn examine(
    deps: &ExecutorDeps,
    clickhouse: &ClickHouseClient,
    window: &TelemetryScanWindow,
    flow_window: &FlowWindow,
    sources: &ProbeSources,
    scans: &[PortScanRow],
    sweeps: &[NetworkSweepRow],
) -> (Vec<NormalizedEvent>, u64) {
    let (secret, previous_secret) = deps.service.encryption_secrets();
    let mut jobs = Jobs {
        pool: &deps.pool,
        secrets: KeySecrets::new(secret, previous_secret.map(str::to_string)),
        project_id: window.project_id,
        window: *flow_window,
        sources,
        read: HashMap::new(),
    };
    let mut scan_checks = Vec::with_capacity(scans.len());
    for row in scans {
        scan_checks.push(jobs.check(row, &row.src_ip).await);
    }
    let mut sweep_checks = Vec::with_capacity(sweeps.len());
    for row in sweeps {
        sweep_checks.push(jobs.check(row, &row.src_ip).await);
    }
    let scans_again: Vec<&PortScanRow> = scan_checks
        .iter()
        .filter(|check| check.is_read_again())
        .map(|check| check.row)
        .collect();
    let sweeps_again: Vec<&NetworkSweepRow> = sweep_checks
        .iter()
        .filter(|check| check.is_read_again())
        .map(|check| check.row)
        .collect();
    let read = read_destinations(clickhouse, window, &scans_again, &sweeps_again).await;
    let mut events: Vec<NormalizedEvent> = Vec::new();
    for check in &scan_checks {
        events.extend(match &check.probe {
            None => build_port_scan_event(check.row, flow_window, None),
            Some(probe) => build_probe_port_scan_event(
                check.row,
                flow_window,
                probe,
                split_scan(check, &read).as_ref(),
            ),
        });
    }
    for check in &sweep_checks {
        events.extend(match &check.probe {
            None => build_network_sweep_event(check.row, flow_window, None),
            Some(probe) => build_probe_network_sweep_event(
                check.row,
                flow_window,
                probe,
                split_sweep(check, &read).as_ref(),
            ),
        });
    }
    (events, read.rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security::telemetry_signals::probe_job::{
        ProbeJobProtocol, ProbeJobService, ProbeJobTarget, ProbeWork,
    };

    fn probe(kind: OneUptimeProbeKind, id: Uuid, addresses: &[&str]) -> OneUptimeProbe {
        OneUptimeProbe {
            identity: ProbeFlowIdentity {
                kind,
                probe_id: id.to_string(),
                name: "Office".to_string(),
            },
            last_alive: None,
            addresses: addresses.iter().map(|a| (*a).to_string()).collect(),
        }
    }

    #[test]
    fn a_probes_addresses_are_the_ones_it_reported_that_are_on_a_network() {
        assert_eq!(
            interface_addresses("10.0.0.5/24, 127.0.0.1/8, fe80::1/64, 10.0.0.5, nonsense"),
            ["10.0.0.5"]
        );
        assert_eq!(
            oneuptime_cloud("172.174.206.132, 57.151.99.0/24 nonsense")
                .map(|probe| probe.addresses),
            Some(vec![
                "172.174.206.132".to_string(),
                "57.151.99.0/24".to_string()
            ])
        );
        assert_eq!(oneuptime_cloud(" "), None);
    }

    #[test]
    fn a_source_is_the_probes_that_connect_from_it_and_oneuptime_clouds_is_any_servers() {
        let (own, global) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let sources = ProbeSources::new(
            vec![
                probe(OneUptimeProbeKind::Project, own, &["10.0.0.5"]),
                probe(
                    OneUptimeProbeKind::OneUptimeCloud,
                    Uuid::nil(),
                    &["57.151.99.0/24"],
                ),
            ],
            vec![global.to_string()],
        );
        assert_eq!(sources.addresses(), ["10.0.0.5"]);
        assert_eq!(sources.find("10.0.0.5"), [0]);
        assert_eq!(sources.find("57.151.99.7"), [1]);
        assert!(sources.find("10.0.0.6").is_empty());
        assert_eq!(sources.job_probe_ids(&[0]), [own]);
        assert_eq!(sources.job_probe_ids(&[1]), [global]);
    }

    #[test]
    fn the_scans_read_again_are_split_into_reads_that_stay_a_size() {
        let scan = |ports: i64| PortScanRow {
            ports,
            ..PortScanRow::default()
        };
        let rows: Vec<PortScanRow> = (0..7).map(|_| scan(30_000)).collect();
        let scans: Vec<&PortScanRow> = rows.iter().collect();
        // At most 20,000 of each are read, so five fill a read.
        let plans = plan_reads(&scans, &[]);
        assert_eq!(
            plans.iter().map(|plan| plan.0.len()).collect::<Vec<_>>(),
            [5, 2]
        );
        assert!(plan_reads(&[], &[]).is_empty());
    }

    #[test]
    fn split_scan_handles_none_empty_and_configured_probe_jobs() {
        let row = PortScanRow {
            src_ip: "10.0.0.5".to_string(),
            dst_ip: "10.0.0.20".to_string(),
            ports: 3,
            sample_ports: vec![8080, 22, 443],
            ..PortScanRow::default()
        };
        let empty_dest = Destinations::default();

        // Missing job -> None (reported as unread).
        let no_job = Check {
            row: &row,
            probe: None,
            job: None,
        };
        assert_eq!(split_scan(&no_job, &empty_dest), None);

        // Empty job -> every port counts as `other`, sample sorted ascending.
        let empty_job = Check {
            row: &row,
            probe: None,
            job: Some(ProbeJob::default()),
        };
        let split_empty = split_scan(&empty_job, &empty_dest);
        assert_eq!(
            split_empty.as_ref().map(|s| (s.own_work, s.other)),
            Some((0, 3))
        );
        assert_eq!(
            split_empty.map(|s| s.sample_other),
            Some(vec![
                "22".to_string(),
                "443".to_string(),
                "8080".to_string()
            ])
        );

        // Configured job matching TCP 443 -> splits own vs other when reached destinations exist.
        let mut job = ProbeJob::default();
        job.add_target(&ProbeJobTarget {
            host: "10.0.0.20".to_string(),
            services: vec![ProbeJobService::new(
                ProbeJobProtocol::Tcp,
                443,
                ProbeWork::Monitor,
            )],
        });
        let configured = Check {
            row: &row,
            probe: None,
            job: Some(job),
        };
        assert_eq!(split_scan(&configured, &empty_dest), None);

        let mut dest = Destinations::default();
        dest.scans.insert(
            statements::scan_key(&row.src_ip, &row.dst_ip),
            vec![
                ProbeScanDestination {
                    dst_port: 443,
                    dst_name: String::new(),
                    protocol: 6,
                },
                ProbeScanDestination {
                    dst_port: 22,
                    dst_name: String::new(),
                    protocol: 6,
                },
            ],
        );
        let split = split_scan(&configured, &dest);
        assert_eq!(split.as_ref().map(|s| (s.own_work, s.other)), Some((1, 2)));
        assert_eq!(split.map(|s| s.sample_other), Some(vec!["22".to_string()]));
    }
}
