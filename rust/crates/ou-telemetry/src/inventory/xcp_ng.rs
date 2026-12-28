//! What an XCP-ng pool holds (`XcpNgResource`): its hosts, virtual machines, storage
//! repositories and disks, read from Xen Orchestra's exporter as Node's ingest read them
//! (`bufferXcpNgSnapshotMetric`, `getXcpNgResourceRows`, `flushXcpNgSnapshotBuffers` and
//! `XcpNgResourceService.bulkUpsert`), what the pool's row says of them
//! (`getInventorySummary`, `recordReportedNames`), and the series worked out of a pool's
//! own before its rows are made (`XcpNgSeriesNormalizer`).

use super::container_host::{parse_id, InventoryWriteError};
use super::heartbeat::{self, Extras, MetadataValue, XCP_NG_POOL};
use super::snapshot::{int4, int8, is_stale, numeric, text_label, Reading};
use super::snapshot_throttle::{compute_fingerprint, FingerprintPart, SnapshotThrottle};
use super::{long_text, short_text, UPSERT_BATCH_SIZE};
use crate::otlp_codec::{
    AnyValue, InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpMetric,
    OtlpMetricData, ResourceMetrics, ScopeMetrics,
};
use crate::pipelines::trim_js;
use crate::server_cache::server_cache;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_kubernetes::js_builtins::math_round;
use ou_model_hooks::resource_feeds::write_updated_line_in;
use sqlx::{PgPool, Postgres, QueryBuilder, Row};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::Duration;

/// `XcpNgResourceKind`.
const HOST: &str = "Host";
const VM: &str = "VM";
const STORAGE_REPOSITORY: &str = "StorageRepository";
const VDI: &str = "VDI";

/// `XCP_NG_POOL_ID_ATTRIBUTE`.
pub const POOL_ID_ATTRIBUTE: &str = "xcp_ng.pool.id";
const POOL_NAME_ATTRIBUTE: &str = "xcp_ng.pool.name";
const XEN_ORCHESTRA_NAME_ATTRIBUTE: &str = "xen_orchestra.name";
const SCOPE_ATTRIBUTE: &str = "xcp_ng.scope";
const ID_ATTRIBUTE: &str = "xcp_ng.id";

/// `XCP_NG_DERIVED_SERIES_SCOPE_NAME`.
const DERIVED_SERIES_SCOPE_NAME: &str = "oneuptime.xcp-ng.health";

/// `XCP_NG_VM_RAN_RECENTLY_HOURS`.
const VM_RAN_RECENTLY_HOURS: i64 = 24;

const RUNNING: &str = "Running";

/// `isXcpNgSnapshotMetric`.
pub fn is_snapshot_metric(name: &str) -> bool {
    ["xcp_host_", "xcp_vm_", "xcp_sr_", "xcp_vdi_", "xcp_pool_"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// `XcpNgTelemetryUtil.normalizePoolIdentifier`: the pool's UUID, trimmed and lower-cased;
/// none when the resource names no pool.
pub fn pool_identifier(attributes: &[KeyValue]) -> Option<String> {
    text_label(attributes, POOL_ID_ATTRIBUTE).map(str::to_lowercase)
}

/// What a resource calls its pool and the Xen Orchestra that reads it
/// (`getXcpNgPoolNameFromAttributes`, `getXenOrchestraNameFromAttributes`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportedNames {
    /// The pool's name; none when it is only the pool's UUID again.
    pub pool: Option<String>,
    /// The Xen Orchestra's name.
    pub xen_orchestra: Option<String>,
}

impl ReportedNames {
    /// What `attributes` say.
    pub fn of(attributes: &[KeyValue]) -> Self {
        Self {
            pool: text_label(attributes, POOL_NAME_ATTRIBUTE)
                .filter(|name| pool_identifier(attributes) != Some(name.to_lowercase()))
                .map(str::to_string),
            xen_orchestra: text_label(attributes, XEN_ORCHESTRA_NAME_ATTRIBUTE).map(str::to_string),
        }
    }
}

/// `getShortIdentifier`: the first block of a pool's UUID.
fn short_identifier(pool_identifier: &str) -> String {
    pool_identifier
        .split('-')
        .next()
        .filter(|block| !block.is_empty())
        .unwrap_or(pool_identifier)
        .chars()
        .take(8)
        .collect()
}

/// `getDefaultPoolName`: the pool's own name, else one made of its UUID.
pub fn default_pool_name(reported: Option<&str>, pool_identifier: &str) -> String {
    reported
        .map(trim_js)
        .filter(|name| !name.is_empty())
        .map_or_else(
            || format!("Pool {}", short_identifier(pool_identifier)),
            str::to_string,
        )
}

/// What a reading said of one field.
#[derive(Debug, Clone, PartialEq)]
enum Said {
    /// It has none: a shared repository has no host of its own.
    Nothing,
    Text(String),
    Number(f64),
    Flag(bool),
}

/// One host, machine, repository or disk as a request's readings say it
/// (`XcpNgResourceBufferEntry`): each field with when it was last said, as a field keeps
/// its own latest reading.
#[derive(Debug, Clone, PartialEq)]
pub struct XcpNgEntry {
    kind: &'static str,
    external_id: String,
    said: BTreeMap<&'static str, (Said, DateTime<Utc>)>,
    cpu_cores: BTreeSet<String>,
    is_control_domain: Option<bool>,
    running_at: Option<DateTime<Utc>>,
    observed_at: DateTime<Utc>,
}

impl XcpNgEntry {
    fn new(kind: &'static str, external_id: String, observed_at: DateTime<Utc>) -> Self {
        Self {
            kind,
            external_id,
            said: BTreeMap::new(),
            cpu_cores: BTreeSet::new(),
            is_control_domain: None,
            running_at: None,
            observed_at,
        }
    }

    /// `setReading`: the field as said now, unless a later reading said it.
    fn say(&mut self, field: &'static str, value: Said, observed_at: DateTime<Utc>) {
        if self
            .said
            .get(field)
            .is_none_or(|(_, said_at)| *said_at <= observed_at)
        {
            self.said.insert(field, (value, observed_at));
        }
    }

    /// `setIdentity`: the field when the reading names it.
    fn identify(&mut self, field: &'static str, value: Option<String>, at: DateTime<Utc>) {
        if let Some(value) = value {
            self.say(field, Said::Text(value), at);
        }
    }

    fn text(&self, field: &str) -> Option<&str> {
        match self.said.get(field) {
            Some((Said::Text(text), _)) => Some(text),
            _ => None,
        }
    }

    fn number(&self, field: &str) -> Option<f64> {
        match self.said.get(field) {
            Some((Said::Number(number), _)) => Some(*number),
            _ => None,
        }
    }

    fn flag(&self, field: &str) -> Option<bool> {
        match self.said.get(field) {
            Some((Said::Flag(flag), _)) => Some(*flag),
            _ => None,
        }
    }

    /// The memory in use, when both the whole and the free part were said.
    fn memory_used(&self) -> Option<f64> {
        Some((self.number("memoryTotalBytes")? - self.number("memoryFreeBytes")?).max(0.0))
    }

    /// `percentOrNull`.
    fn percent(used: Option<f64>, size: Option<f64>) -> Option<f64> {
        let size = size.filter(|size| *size > 0.0)?;
        Some(round(((used? / size) * 100.0).clamp(0.0, 100.0), 100.0))
    }
}

/// `round(value, digits)`, `factor` being ten to the digits.
fn round(value: f64, factor: f64) -> f64 {
    math_round(value * factor) / factor
}

/// What a request says of one pool.
#[derive(Debug, Clone, Default)]
pub struct XcpNgSnapshot {
    /// By `<kind>|<externalId>`.
    entries: BTreeMap<String, XcpNgEntry>,
    /// Whether a reading of the pool came, and not only its agent's own metrics.
    was_read: bool,
    /// What the batch calls the pool and its Xen Orchestra.
    pub names: ReportedNames,
}

impl XcpNgSnapshot {
    /// `bufferXcpNgSnapshotMetric`: one reading of the pool's snapshot.
    pub fn observe(&mut self, reading: &Reading<'_>) {
        if reading.is_stale {
            return;
        }
        self.was_read = true;
        if reading.metric.starts_with("xcp_host_") {
            self.fold_host(reading);
        } else if reading.metric.starts_with("xcp_vm_") {
            self.fold_vm(reading);
        } else if reading.metric.starts_with("xcp_sr_") {
            self.fold_storage_repository(reading);
        } else if reading.metric.starts_with("xcp_vdi_") {
            self.fold_vdi(reading);
        }
    }

    /// The names a resource of the batch says; the first said of each is kept while a later
    /// one says none.
    pub fn name(&mut self, names: ReportedNames) {
        if names.pool.is_some() {
            self.names.pool = names.pool;
        }
        if names.xen_orchestra.is_some() {
            self.names.xen_orchestra = names.xen_orchestra;
        }
    }

    fn entry(
        &mut self,
        kind: &'static str,
        id_label: &str,
        reading: &Reading<'_>,
    ) -> Option<&mut XcpNgEntry> {
        let external_id = reading.label(id_label)?.to_lowercase();
        let entry = self
            .entries
            .entry(format!("{kind}|{external_id}"))
            .or_insert_with(|| XcpNgEntry::new(kind, external_id, reading.observed_at));
        entry.observed_at = entry.observed_at.max(reading.observed_at);
        Some(entry)
    }

    fn fold_host(&mut self, reading: &Reading<'_>) {
        let at = reading.observed_at;
        let text = |key: &str| reading.label(key).map(str::to_string);
        let Some(entry) = self.entry(HOST, "uuid", reading) else {
            return;
        };
        entry.identify("name", text("host_name"), at);
        let field = match reading.metric {
            "xcp_host_status" => {
                if let Some(state) = text("power_state") {
                    entry.say("isUp", Said::Flag(state == RUNNING), at);
                    entry.say("powerState", Said::Text(state), at);
                }
                if let Some(enabled) = reading.label("enabled") {
                    let enabled = enabled.eq_ignore_ascii_case("true");
                    entry.say("isEnabled", Said::Flag(enabled), at);
                }
                entry.say("tags", tags_of(reading), at);
                return;
            }
            "xcp_host_cpu_average" => {
                entry.say("cpuPercent", Said::Number(reading.value * 100.0), at);
                return;
            }
            "xcp_host_cpu_core_usage" => {
                entry.cpu_cores.extend(text("core"));
                return;
            }
            "xcp_host_uptime_seconds" => "uptimeSeconds",
            "xcp_host_memory_total_bytes" => "memoryTotalBytes",
            "xcp_host_memory_free_bytes" => "memoryFreeBytes",
            "xcp_host_running_vcpus" => "runningVcpuCount",
            "xcp_host_load_average" => "loadAverage",
            "xcp_host_power_consumption_watts" => "powerWatts",
            _ => return,
        };
        entry.say(field, Said::Number(reading.value), at);
    }

    fn fold_vm(&mut self, reading: &Reading<'_>) {
        let at = reading.observed_at;
        let text = |key: &str| reading.label(key).map(str::to_string);
        let Some(entry) = self.entry(VM, "uuid", reading) else {
            return;
        };
        entry.identify("name", text("vm_name"), at);
        if reading.metric == "xcp_vm_status" {
            if let Some(state) = text("power_state") {
                let is_running = state == RUNNING;
                entry.say("isUp", Said::Flag(is_running), at);
                entry.say("powerState", Said::Text(state), at);
                if is_running {
                    entry.running_at = entry.running_at.max(Some(at));
                }
            }
            entry.is_control_domain.get_or_insert(false);
            entry.say("tags", tags_of(reading), at);
            return;
        }
        if reading.metric == "xcp_vm_uptime_seconds" {
            entry.say("uptimeSeconds", Said::Number(reading.value), at);
            return;
        }
        entry.identify(
            "parentHostExternalId",
            reading.label("host_id").map(str::to_lowercase),
            at,
        );
        entry.identify("parentHostName", text("host_name"), at);
        if let Some(is_control_domain) = reading.label("is_control_domain") {
            entry.is_control_domain = Some(is_control_domain.eq_ignore_ascii_case("true"));
        }
        // A host's control domain has no status series: it runs while it is read.
        if entry.is_control_domain == Some(true) {
            entry.say("powerState", Said::Text(RUNNING.to_string()), at);
            entry.say("isUp", Said::Flag(true), at);
            entry.say("tags", tags_of(reading), at);
        }
        match reading.metric {
            "xcp_vm_cpu_usage" => {
                entry.say("cpuPercent", Said::Number(reading.value * 100.0), at);
            }
            "xcp_vm_memory_bytes" => {
                entry.say("memoryTotalBytes", Said::Number(reading.value), at);
            }
            "xcp_vm_memory_internal_free_bytes" => {
                entry.say("memoryFreeBytes", Said::Number(reading.value), at);
            }
            "xcp_vm_power_consumption_watts" => {
                entry.say("powerWatts", Said::Number(reading.value), at);
            }
            "xcp_vm_cpu_core_usage" => entry.cpu_cores.extend(text("core")),
            _ => {}
        }
    }

    fn fold_storage_repository(&mut self, reading: &Reading<'_>) {
        let at = reading.observed_at;
        let text = |key: &str| reading.label(key).map(str::to_string);
        let Some(entry) = self.entry(STORAGE_REPOSITORY, "sr_uuid", reading) else {
            return;
        };
        entry.identify("name", text("sr_name"), at);
        entry.identify("srType", text("sr_type"), at);
        entry.identify("contentType", text("content_type"), at);
        // A repository one host holds names the host; a shared one names none.
        let host_id = reading.label("host_id").map(str::to_lowercase);
        entry.say("isShared", Said::Flag(host_id.is_none()), at);
        let host_name = host_id.as_ref().and_then(|_| text("host_name"));
        entry.say("parentHostExternalId", text_or_nothing(host_id), at);
        entry.say("parentHostName", text_or_nothing(host_name), at);
        entry.say("tags", tags_of(reading), at);
        let field = match reading.metric {
            "xcp_sr_physical_size_bytes" => "diskSizeBytes",
            "xcp_sr_physical_usage_bytes" => "diskUsedBytes",
            "xcp_sr_virtual_size_bytes" => "virtualAllocationBytes",
            _ => return,
        };
        entry.say(field, Said::Number(reading.value), at);
    }

    fn fold_vdi(&mut self, reading: &Reading<'_>) {
        let at = reading.observed_at;
        let text = |key: &str| reading.label(key).map(str::to_string);
        let Some(entry) = self.entry(VDI, "vdi_uuid", reading) else {
            return;
        };
        entry.identify("name", text("vdi_name"), at);
        entry.identify(
            "storageRepositoryExternalId",
            reading.label("sr_uuid").map(str::to_lowercase),
            at,
        );
        entry.identify("storageRepositoryName", text("sr_name"), at);
        entry.identify("srType", text("sr_type"), at);
        // A disk no machine uses names none: one that was detached loses its machine.
        let vm_id = reading.label("vm_uuid").map(str::to_lowercase);
        let vm_name = vm_id.as_ref().and_then(|_| text("vm_name"));
        entry.say("vmExternalId", text_or_nothing(vm_id), at);
        entry.say("vmName", text_or_nothing(vm_name), at);
        let field = match reading.metric {
            "xcp_vdi_virtual_size_bytes" => "diskSizeBytes",
            "xcp_vdi_physical_usage_bytes" => "diskUsedBytes",
            _ => return,
        };
        entry.say(field, Said::Number(reading.value), at);
    }
}

/// The resource's tags as its status names them; empty for none, so tags taken away go.
fn tags_of(reading: &Reading<'_>) -> Said {
    Said::Text(reading.label("tags").unwrap_or_default().to_string())
}

fn text_or_nothing(value: Option<String>) -> Said {
    value.map_or(Said::Nothing, Said::Text)
}

/// What a request says of the XCP-ng pools, by pool row id.
#[derive(Debug, Default)]
pub struct XcpNgInventory {
    /// By pool.
    pub pools: BTreeMap<String, XcpNgSnapshot>,
}

impl XcpNgInventory {
    /// Whether it holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.pools.values().all(|pool| !pool.was_read)
    }

    /// `flushXcpNgSnapshotBuffers`. Never fails: a failure is logged.
    pub async fn flush(self, pool: &PgPool, project_id: &str) {
        for (pool_id, snapshot) in self.pools {
            let entries: Vec<XcpNgEntry> = snapshot.entries.into_values().collect();
            let entry_count = entries.len();
            flush_resources(pool, project_id, &pool_id, entries).await;
            if !snapshot.was_read {
                continue;
            }
            flush_summary(pool, project_id, &pool_id, entry_count).await;
            flush_names(pool, &pool_id, &snapshot.names).await;
        }
    }
}

async fn flush_resources(pool: &PgPool, project_id: &str, pool_id: &str, entries: Vec<XcpNgEntry>) {
    flush_resources_with(
        pool,
        project_id,
        pool_id,
        entries,
        &SnapshotThrottle::global(),
    )
    .await;
}

async fn flush_resources_with(
    pool: &PgPool,
    project_id: &str,
    pool_id: &str,
    entries: Vec<XcpNgEntry>,
    throttle: &SnapshotThrottle,
) {
    let selection = throttle
        .filter_due(
            "xcpng-resource",
            entries,
            |entry: &XcpNgEntry| format!("{pool_id}:{}:{}", entry.kind, entry.external_id),
            |entry: &XcpNgEntry| {
                compute_fingerprint(&[
                    entry.text("name").into(),
                    entry.text("powerState").into(),
                    entry.flag("isUp").into(),
                    entry.flag("isEnabled").into(),
                    entry.is_control_domain.into(),
                    entry.text("parentHostExternalId").into(),
                    entry.text("parentHostName").into(),
                    entry.text("storageRepositoryExternalId").into(),
                    entry.text("vmExternalId").into(),
                ])
            },
        )
        .await;
    if selection.due.is_empty() {
        return;
    }
    match upsert_resources(pool, project_id, pool_id, &selection.due).await {
        Ok(()) => selection.commit(),
        Err(err) => {
            selection.release().await;
            tracing::warn!(
                "XCP-ng snapshot writeback (inventory) failed for XCP-ng pool {pool_id}: {err}"
            );
        }
    }
}

/// The pool's row as seen now, with what its inventory counts.
async fn flush_summary(pool: &PgPool, project_id: &str, pool_id: &str, entry_count: usize) {
    // A request's rows: far below f64's exact integers.
    #[allow(clippy::cast_precision_loss)]
    let fingerprint = compute_fingerprint(&[FingerprintPart::Number(entry_count as f64)]);
    let selection = SnapshotThrottle::global()
        .filter_due(
            "xcpng-pool-summary",
            vec![()],
            |()| pool_id.to_string(),
            |()| fingerprint.clone(),
        )
        .await;
    if selection.due.is_empty() {
        return;
    }
    match inventory_summary(pool, project_id, pool_id).await {
        Ok(extras) => {
            heartbeat::write_extras(pool, &XCP_NG_POOL, pool_id, &extras).await;
            selection.commit();
        }
        Err(err) => {
            selection.release().await;
            tracing::warn!(
                "XCP-ng snapshot writeback (pool) failed for XCP-ng pool {pool_id}: {err}"
            );
        }
    }
}

async fn flush_names(pool: &PgPool, pool_id: &str, names: &ReportedNames) {
    if names.pool.is_none() && names.xen_orchestra.is_none() {
        return;
    }
    let fingerprint = compute_fingerprint(&[
        names.pool.as_deref().into(),
        names.xen_orchestra.as_deref().into(),
    ]);
    let selection = SnapshotThrottle::global()
        .filter_due(
            "xcpng-pool-names",
            vec![()],
            |()| pool_id.to_string(),
            |()| fingerprint.clone(),
        )
        .await;
    if selection.due.is_empty() {
        return;
    }
    match record_reported_names(pool, pool_id, names).await {
        Ok(()) => selection.commit(),
        Err(err) => {
            selection.release().await;
            tracing::warn!(
                "XcpNgPoolService.recordReportedNames failed for XCP-ng pool {pool_id}: {err}"
            );
        }
    }
}

/// The columns a later snapshot writes only where it says something.
const COALESCED_COLUMNS: [&str; 26] = [
    "name",
    "powerState",
    "isUp",
    "isEnabled",
    "isControlDomain",
    "parentHostExternalId",
    "parentHostName",
    "storageRepositoryExternalId",
    "storageRepositoryName",
    "uptimeSeconds",
    "latestCpuPercent",
    "cpuCount",
    "runningVcpuCount",
    "loadAverage",
    "latestMemoryBytes",
    "maxMemoryBytes",
    "latestMemoryPercent",
    "latestDiskBytes",
    "maxDiskBytes",
    "latestDiskPercent",
    "virtualAllocationBytes",
    "srType",
    "contentType",
    "isShared",
    "powerWatts",
    "tags",
];

/// `XcpNgResourceService.bulkUpsert`.
async fn upsert_resources(
    pool: &PgPool,
    project_id: &str,
    pool_id: &str,
    entries: &[XcpNgEntry],
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let xcp_ng_pool = parse_id(pool_id)?;
    let kept: String = COALESCED_COLUMNS
        .iter()
        .map(|column| {
            format!(r#""{column}" = COALESCE(EXCLUDED."{column}", "XcpNgResource"."{column}"), "#)
        })
        .collect();
    let machine: String = ["vmExternalId", "vmName"]
        .iter()
        .map(|column| {
            format!(
                r#""{column}" = CASE WHEN EXCLUDED."kind" = 'VDI' THEN EXCLUDED."{column}" ELSE COALESCE(EXCLUDED."{column}", "XcpNgResource"."{column}") END, "#
            )
        })
        .collect();
    let bytes = |value: Option<f64>| int8(value.map(|value| value.max(0.0)));
    for chunk in entries.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"INSERT INTO "XcpNgResource" (
              "projectId", "xcpNgPoolId", "kind", "externalId", "name", "powerState", "isUp",
              "isEnabled", "isControlDomain", "parentHostExternalId", "parentHostName",
              "storageRepositoryExternalId", "storageRepositoryName", "vmExternalId", "vmName",
              "uptimeSeconds", "lastRunningAt", "latestCpuPercent", "cpuCount",
              "runningVcpuCount", "loadAverage", "latestMemoryBytes", "maxMemoryBytes",
              "latestMemoryPercent", "latestDiskBytes", "maxDiskBytes", "latestDiskPercent",
              "virtualAllocationBytes", "srType", "contentType", "isShared", "powerWatts",
              "tags", "metricsUpdatedAt", "lastSeenAt", "version", "createdByActorType") "#,
        );
        query.push_values(chunk, |mut row, entry| {
            let short = |field: &str| entry.text(field).map(short_text);
            let (disk_used, disk_size) =
                (entry.number("diskUsedBytes"), entry.number("diskSizeBytes"));
            let disk_percent = (entry.kind == STORAGE_REPOSITORY)
                .then(|| XcpNgEntry::percent(disk_used, disk_size))
                .flatten();
            let memory_total = entry.number("memoryTotalBytes");
            let memory_used = entry.memory_used();
            row.push_bind(project)
                .push_bind(xcp_ng_pool)
                .push_bind(entry.kind)
                .push_bind(short_text(&entry.external_id))
                .push_bind(short("name"))
                .push_bind(short("powerState"))
                .push_bind(entry.flag("isUp"))
                .push_bind(entry.flag("isEnabled"))
                .push_bind(entry.is_control_domain)
                .push_bind(short("parentHostExternalId"))
                .push_bind(short("parentHostName"))
                .push_bind(short("storageRepositoryExternalId"))
                .push_bind(short("storageRepositoryName"))
                .push_bind(short("vmExternalId"))
                .push_bind(short("vmName"))
                .push_bind(int4(entry.number("uptimeSeconds")))
                .push_bind(entry.running_at)
                .push_bind(numeric(
                    entry
                        .number("cpuPercent")
                        .map(|percent| round(percent, 100.0)),
                ))
                .push_unseparated("::numeric")
                .push_bind(
                    (!entry.cpu_cores.is_empty())
                        .then(|| i32::try_from(entry.cpu_cores.len()).unwrap_or(i32::MAX)),
                )
                .push_bind(int4(entry.number("runningVcpuCount")))
                .push_bind(numeric(
                    entry.number("loadAverage").map(|load| round(load, 1000.0)),
                ))
                .push_unseparated("::numeric")
                .push_bind(bytes(memory_used))
                .push_bind(bytes(memory_total))
                .push_bind(numeric(XcpNgEntry::percent(memory_used, memory_total)))
                .push_unseparated("::numeric")
                .push_bind(bytes(disk_used))
                .push_bind(bytes(disk_size))
                .push_bind(numeric(disk_percent))
                .push_unseparated("::numeric")
                .push_bind(bytes(entry.number("virtualAllocationBytes")))
                .push_bind(short("srType"))
                .push_bind(short("contentType"))
                .push_bind(entry.flag("isShared"))
                .push_bind(numeric(
                    entry.number("powerWatts").map(|watts| round(watts, 100.0)),
                ))
                .push_unseparated("::numeric")
                .push_bind(entry.text("tags").map(long_text))
                .push_bind(entry.observed_at)
                .push_bind(entry.observed_at)
                .push_bind(0_i32)
                .push("'System'");
        });
        query.push(format!(
            r#" ON CONFLICT ("projectId", "xcpNgPoolId", "kind", "externalId") DO UPDATE SET
              {kept}{machine}
              "lastRunningAt" = GREATEST(EXCLUDED."lastRunningAt", "XcpNgResource"."lastRunningAt"),
              "metricsUpdatedAt" = EXCLUDED."metricsUpdatedAt",
              "lastSeenAt" = EXCLUDED."lastSeenAt",
              "updatedAt" = now()
            WHERE EXCLUDED."lastSeenAt" >= "XcpNgResource"."lastSeenAt""#
        ));
        query.build().execute(pool).await?;
    }
    Ok(())
}

/// `XcpNgResourceService.getInventorySummary`, as the pool's row holds it: control domains
/// are no machines of the pool, and what an ISO or a raw disk repository holds is no
/// storage to fill.
async fn inventory_summary(
    pool: &PgPool,
    project_id: &str,
    pool_id: &str,
) -> Result<Extras, InventoryWriteError> {
    let row = sqlx::query(
        r#"SELECT
          COUNT(*) FILTER (WHERE "kind" = 'Host')::int AS "hostCount",
          COUNT(*) FILTER (WHERE "kind" = 'Host' AND "isUp" IS TRUE)::int AS "runningHostCount",
          COUNT(*) FILTER (WHERE "kind" = 'Host' AND "isEnabled" IS FALSE)::int AS "disabledHostCount",
          COUNT(*) FILTER (WHERE "kind" = 'VM' AND "isControlDomain" IS NOT TRUE)::int AS "vmCount",
          COUNT(*) FILTER (WHERE "kind" = 'VM' AND "isControlDomain" IS NOT TRUE AND "isUp" IS TRUE)::int AS "runningVmCount",
          COUNT(*) FILTER (WHERE "kind" = 'StorageRepository')::int AS "storageRepositoryCount",
          COUNT(*) FILTER (WHERE "kind" = 'VDI')::int AS "vdiCount",
          COALESCE(SUM("maxDiskBytes") FILTER (WHERE "kind" = 'StorageRepository' AND COALESCE("contentType", '') NOT IN ('iso', 'disk') AND "maxDiskBytes" > 0), 0)::bigint AS "storageCapacityBytes",
          COALESCE(SUM("latestDiskBytes") FILTER (WHERE "kind" = 'StorageRepository' AND COALESCE("contentType", '') NOT IN ('iso', 'disk') AND "maxDiskBytes" > 0), 0)::bigint AS "storageUsedBytes"
        FROM "XcpNgResource"
        WHERE "projectId" = $1 AND "xcpNgPoolId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(parse_id(project_id)?)
    .bind(parse_id(pool_id)?)
    .fetch_one(pool)
    .await?;
    let mut extras: Extras = Vec::new();
    for column in [
        "hostCount",
        "runningHostCount",
        "disabledHostCount",
        "vmCount",
        "runningVmCount",
        "storageRepositoryCount",
        "vdiCount",
    ] {
        extras.push((column, Some(MetadataValue::Integer(row.try_get(column)?))));
    }
    for column in ["storageCapacityBytes", "storageUsedBytes"] {
        extras.push((column, Some(MetadataValue::Bigint(row.try_get(column)?))));
    }
    Ok(extras)
}

/// `getXcpNgPoolNameToFollow`: the pool's reported name, while its name in OneUptime is
/// still one OneUptime gave it from the earlier one; nobody's own choice is written over.
fn name_to_follow<'a>(
    current: &str,
    previous_reported: &str,
    reported: &'a str,
    pool_identifier: &str,
) -> Option<&'a str> {
    if reported.is_empty() || current == reported {
        return None;
    }
    let short = short_identifier(pool_identifier);
    let is_ours = |name: &str| current == name || current == format!("{name} ({short})");
    let placeholder = default_pool_name(None, pool_identifier);
    (is_ours(&placeholder) || (!previous_reported.is_empty() && is_ours(previous_reported)))
        .then_some(reported)
}

/// `getUnusedName`: the name, told apart by the pool's UUID when another pool has it.
pub async fn unused_name(
    pool: &PgPool,
    project_id: uuid::Uuid,
    name: &str,
    pool_identifier: &str,
    except: Option<uuid::Uuid>,
) -> Result<String, sqlx::Error> {
    let holder: Option<uuid::Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "XcpNgPool"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND lower("name") = lower($2)
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(name)
    .fetch_optional(pool)
    .await?;
    Ok(match holder {
        Some(holder) if except != Some(holder) => {
            format!("{name} ({})", short_identifier(pool_identifier))
        }
        _ => name.to_string(),
    })
}

/// `XcpNgPoolService.recordReportedNames`: what Xen Orchestra calls the pool, and the
/// pool's own name following it, which its Feed then says. Looked at once ten minutes while the
/// names stay.
async fn record_reported_names(
    pool: &PgPool,
    pool_id: &str,
    names: &ReportedNames,
) -> Result<(), InventoryWriteError> {
    let reported = short_text(names.pool.as_deref().unwrap_or_default());
    let xen_orchestra = short_text(names.xen_orchestra.as_deref().unwrap_or_default());
    let cache_key = format!("xcp-ng-pool-reported-names-{pool_id}");
    let fingerprint = serde_json::json!([reported, xen_orchestra]).to_string();
    let cache = server_cache();
    if cache.get(&cache_key).await.ok().flatten().as_deref() == Some(fingerprint.as_str()) {
        return Ok(());
    }
    let id = parse_id(pool_id)?;
    let row = sqlx::query(
        r#"SELECT "projectId", "name", "reportedName", "xenOrchestraName", "poolIdentifier"
           FROM "XcpNgPool" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(());
    };
    let text = |column: &str| -> Result<String, sqlx::Error> {
        Ok(row
            .try_get::<Option<String>, _>(column)?
            .unwrap_or_default())
    };
    let current = text("name")?;
    let pool_identifier = text("poolIdentifier")?.to_lowercase();
    let previous_reported = text("reportedName")?;
    let name = match name_to_follow(
        trim_js(&current),
        trim_js(&previous_reported),
        &reported,
        &pool_identifier,
    ) {
        Some(name) => {
            let project_id: uuid::Uuid = row.try_get("projectId")?;
            Some(unused_name(pool, project_id, name, &pool_identifier, Some(id)).await?)
                .filter(|name| *name != current)
        }
        None => None,
    };
    let reported = Some(reported).filter(|name| !name.is_empty() && *name != previous_reported);
    let xen_orchestra = Some(xen_orchestra)
        .filter(|name| !name.is_empty() && text("xenOrchestraName").ok().as_ref() != Some(name));
    if name.is_some() || reported.is_some() || xen_orchestra.is_some() {
        sqlx::query(
            r#"UPDATE "XcpNgPool" SET "name" = COALESCE($2, "name"),
                 "reportedName" = COALESCE($3, "reportedName"),
                 "xenOrchestraName" = COALESCE($4, "xenOrchestraName"), "updatedAt" = now()
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(name.as_deref().map(short_text))
        .bind(reported)
        .bind(xen_orchestra)
        .execute(pool)
        .await?;
        if name.is_some() {
            write_updated_line_in(pool, "XcpNgPool", pool_id, &["name"]).await;
        }
    }
    // Best effort: without it the names are read again within the minute.
    let _ = cache
        .set(&cache_key, fingerprint, Duration::from_secs(10 * 60))
        .await;
    Ok(())
}

// --- the series worked out of a pool's own ---

/// `XCP_NG_RATE_TYPED_AS_COUNTER_SERIES`: rates the exporter sends typed as counters.
const RATES_TYPED_AS_COUNTERS: [&str; 8] = [
    "xcp_host_network_receive_bytes_total",
    "xcp_host_network_transmit_bytes_total",
    "xcp_vm_network_receive_bytes_total",
    "xcp_vm_network_transmit_bytes_total",
    "xcp_vm_network_receive_errors_total",
    "xcp_vm_network_transmit_errors_total",
    "xcp_vm_disk_read_bytes_total",
    "xcp_vm_disk_write_bytes_total",
];

fn metric_points(data: &OtlpMetricData) -> &[NumberDataPoint] {
    match data {
        OtlpMetricData::Gauge(points) => points,
        OtlpMetricData::Sum { data_points, .. } => data_points,
        _ => &[],
    }
}

/// `getXcpNgDatapointIdentity`: what a series is of, and that resource's id.
fn series_identity(
    metric: &str,
    labels: &[KeyValue],
    pool_identifier: &str,
) -> Option<(&'static str, Option<String>)> {
    let (scope, id_label) = [
        ("xcp_pool_", "pool", None),
        ("xcp_host_", "host", Some("uuid")),
        ("xcp_vm_", "vm", Some("uuid")),
        ("xcp_sr_", "sr", Some("sr_uuid")),
        ("xcp_vdi_", "vdi", Some("vdi_uuid")),
        ("xcp_xostor_", "xostor", Some("sr_uuid")),
        ("xcp_ng.pool.", "pool", None),
        ("xcp_ng.host.", "host", Some("uuid")),
        ("xcp_ng.vm.", "vm", Some("uuid")),
    ]
    .into_iter()
    .find_map(|(prefix, scope, id_label)| {
        metric.starts_with(prefix).then_some((scope, id_label))
    })?;
    let id = match id_label {
        None => Some(pool_identifier.to_string()).filter(|id| !id.is_empty()),
        Some(label) => text_label(labels, label).map(str::to_lowercase),
    };
    Some((scope, id))
}

/// `stampIdentity`: the pages and monitors filter every series of the pool by these two.
fn stamp_identity(metric: &str, point: &mut NumberDataPoint, pool_identifier: &str) {
    let Some((scope, id)) = series_identity(metric, &point.attributes, pool_identifier) else {
        return;
    };
    let mut stamp = |key: &str, value: Option<String>| {
        if let Some(value) = value {
            if !point.attributes.iter().any(|label| label.key == key) {
                point.attributes.push(KeyValue {
                    key: key.to_string(),
                    value: AnyValue::String(value),
                });
            }
        }
    };
    stamp(SCOPE_ATTRIBUTE, Some(scope.to_string()));
    stamp(ID_ATTRIBUTE, id);
}

/// `deriveDatapoint`: the reading `is_on` makes of a status, without the status's own
/// labels, so the series stays one when the status changes.
fn derived_point(source: &NumberDataPoint, is_on: bool) -> NumberDataPoint {
    NumberDataPoint {
        attributes: source
            .attributes
            .iter()
            .filter(|label| label.key != "power_state" && label.key != "enabled")
            .cloned()
            .collect(),
        start_time_unix_nano: source.start_time_unix_nano,
        time_unix_nano: source.time_unix_nano,
        value: Some(NumberValue::Double(if is_on { 1.0 } else { 0.0 })),
        ..NumberDataPoint::default()
    }
}

/// `normalizeXcpNgEnvelope`: rates typed as counters are gauges, every series names what it
/// is of, and each host's and machine's status is a number too, which a monitor can check.
fn normalize(
    resource_metrics: &mut ResourceMetrics,
    pool_identifier: &str,
    ran_recently: &HashSet<String>,
) {
    let mut host_running = Vec::new();
    let mut host_enabled = Vec::new();
    let mut vm_running = Vec::new();
    let mut vm_stopped_after_running = Vec::new();
    for metric in resource_metrics
        .scope_metrics
        .iter_mut()
        .flat_map(|scope_metrics| &mut scope_metrics.metrics)
    {
        if RATES_TYPED_AS_COUNTERS.contains(&metric.name.as_str()) {
            if let OtlpMetricData::Sum { data_points, .. } = &mut metric.data {
                metric.data = OtlpMetricData::Gauge(std::mem::take(data_points));
            }
        }
        let points = match &mut metric.data {
            OtlpMetricData::Gauge(points) => points,
            OtlpMetricData::Sum { data_points, .. } => data_points,
            _ => continue,
        };
        for point in points {
            stamp_identity(&metric.name, point, pool_identifier);
            if is_stale(point) {
                continue;
            }
            let power_state = text_label(&point.attributes, "power_state");
            match metric.name.as_str() {
                "xcp_host_status" => {
                    if let Some(state) = power_state {
                        host_running.push(derived_point(point, state == RUNNING));
                    }
                    if let Some(enabled) = text_label(&point.attributes, "enabled") {
                        let is_enabled = enabled.eq_ignore_ascii_case("true");
                        host_enabled.push(derived_point(point, is_enabled));
                    }
                }
                "xcp_vm_status" => {
                    let uuid = text_label(&point.attributes, "uuid").map(str::to_lowercase);
                    if let (Some(state), Some(uuid)) = (power_state, uuid) {
                        vm_running.push(derived_point(point, state == RUNNING));
                        let stopped = matches!(state, "Halted" | "Paused");
                        vm_stopped_after_running.push(derived_point(
                            point,
                            stopped && ran_recently.contains(&uuid),
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    let derived: Vec<OtlpMetric> = [
        (
            "xcp_ng.host.running",
            "1 while Xen Orchestra reports the host Running, else 0 (derived by OneUptime from xcp_host_status).",
            host_running,
        ),
        (
            "xcp_ng.host.enabled",
            "1 while the host is enabled, 0 in maintenance mode (derived by OneUptime from xcp_host_status).",
            host_enabled,
        ),
        (
            "xcp_ng.vm.running",
            "1 while the VM is Running, else 0 (derived by OneUptime from xcp_vm_status).",
            vm_running,
        ),
        (
            "xcp_ng.vm.stopped_after_running",
            "1 while a VM that ran in the last 24 hours is Halted or Paused, else 0 (derived by OneUptime).",
            vm_stopped_after_running,
        ),
    ]
    .into_iter()
    .filter(|(_, _, points)| !points.is_empty())
    .map(|(name, description, mut points)| {
        for point in &mut points {
            stamp_identity(name, point, pool_identifier);
        }
        OtlpMetric {
            name: name.to_string(),
            description: description.to_string(),
            unit: "1".to_string(),
            data: OtlpMetricData::Gauge(points),
        }
    })
    .collect();
    if derived.is_empty() {
        return;
    }
    resource_metrics.scope_metrics.push(ScopeMetrics {
        scope: Some(InstrumentationScope {
            name: DERIVED_SERIES_SCOPE_NAME.to_string(),
            version: "1".to_string(),
            ..InstrumentationScope::default()
        }),
        metrics: derived,
        ..ScopeMetrics::default()
    });
}

/// `XcpNgSeriesIngest.normalizeEnvelope`: [`normalize`], with the machines that are down
/// now and ran within a day. When that cannot be read no machine counts as stopped after
/// running, and the series go through.
pub async fn normalize_series(
    pool: &PgPool,
    project_id: &str,
    pool_id: &str,
    pool_identifier: &str,
    resource_metrics: &mut ResourceMetrics,
) {
    let down: BTreeSet<String> = resource_metrics
        .scope_metrics
        .iter()
        .flat_map(|scope_metrics| &scope_metrics.metrics)
        .filter(|metric| metric.name == "xcp_vm_status")
        .flat_map(|metric| metric_points(&metric.data))
        .filter(|point| !is_stale(point))
        .filter(|point| {
            text_label(&point.attributes, "power_state").is_some_and(|state| state != RUNNING)
        })
        .filter_map(|point| text_label(&point.attributes, "uuid"))
        .map(str::to_lowercase)
        .collect();
    let ran_recently = if down.is_empty() {
        HashSet::new()
    } else {
        match vms_that_ran_recently(pool, project_id, pool_id, down).await {
            Ok(ran_recently) => ran_recently,
            Err(err) => {
                tracing::warn!(
                    "Reading which VMs of XCP-ng pool {pool_id} ran recently failed; no VM counts as stopped after running this minute: {err}"
                );
                HashSet::new()
            }
        }
    };
    normalize(resource_metrics, pool_identifier, &ran_recently);
}

/// `XcpNgResourceService.findVmsThatRanRecently`.
async fn vms_that_ran_recently(
    pool: &PgPool,
    project_id: &str,
    pool_id: &str,
    vm_ids: BTreeSet<String>,
) -> Result<HashSet<String>, InventoryWriteError> {
    let ids: Vec<String> = sqlx::query_scalar(
        r#"SELECT "externalId" FROM "XcpNgResource"
           WHERE "projectId" = $1 AND "xcpNgPoolId" = $2 AND "kind" = 'VM'
             AND "externalId" = ANY($3) AND "lastRunningAt" >= $4 AND "deletedAt" IS NULL"#,
    )
    .bind(parse_id(project_id)?)
    .bind(parse_id(pool_id)?)
    .bind(vm_ids.into_iter().collect::<Vec<String>>())
    .bind(Utc::now() - ChronoDuration::hours(VM_RAN_RECENTLY_HOURS))
    .fetch_all(pool)
    .await?;
    Ok(ids.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn kv(k: &str, v: &str) -> KeyValue {
        KeyValue {
            key: k.to_string(),
            value: AnyValue::String(v.to_string()),
        }
    }

    fn mk_reading<'a>(
        metric: &'a str,
        value: f64,
        observed_at: DateTime<Utc>,
        is_stale: bool,
        labels: &'a [KeyValue],
    ) -> Reading<'a> {
        Reading {
            scope: "",
            metric,
            value,
            observed_at,
            is_stale,
            labels,
        }
    }

    #[test]
    fn helpers_and_snapshot_observe_cover_all_xcp_ng_resource_kinds() {
        assert!(is_snapshot_metric("xcp_host_status"));
        assert!(!is_snapshot_metric("other_metric"));
        let pid = "ABCDEF12-3456-7890-ABCD-EF1234567890";
        let attrs = [
            kv(POOL_ID_ATTRIBUTE, pid),
            kv(POOL_NAME_ATTRIBUTE, "Prod Pool"),
            kv(XEN_ORCHESTRA_NAME_ATTRIBUTE, "XO-1"),
        ];
        assert_eq!(
            pool_identifier(&attrs).as_deref(),
            Some("abcdef12-3456-7890-abcd-ef1234567890")
        );
        let names = ReportedNames::of(&attrs);
        assert_eq!(names.pool.as_deref(), Some("Prod Pool"));
        assert_eq!(names.xen_orchestra.as_deref(), Some("XO-1"));
        // Pool name equal to UUID is ignored.
        let same_name = [kv(POOL_ID_ATTRIBUTE, pid), kv(POOL_NAME_ATTRIBUTE, pid)];
        assert_eq!(ReportedNames::of(&same_name).pool, None);
        assert_eq!(default_pool_name(None, pid), "Pool ABCDEF12");
        assert_eq!(default_pool_name(Some("MyPool"), pid), "MyPool");
        assert_eq!(
            name_to_follow("Pool abcdef12", "", "Prod", "abcdef12-0000"),
            Some("Prod")
        );
        assert_eq!(
            name_to_follow("Custom", "Old", "Prod", "abcdef12-0000"),
            None
        );
        assert_eq!(name_to_follow("Prod", "", "Prod", "abcdef12-0000"), None);

        let now = Utc::now();
        let mut snap = XcpNgSnapshot::default();
        snap.name(names);
        // Stale reading ignored.
        snap.observe(&mk_reading(
            "xcp_host_status",
            1.0,
            now,
            true,
            &[kv("uuid", "h1")],
        ));
        assert!(!snap.was_read);

        // Host readings + missing uuid ignored + unknown host metric ignored.
        snap.observe(&mk_reading("xcp_host_status", 1.0, now, false, &[]));
        let h_lbls = [
            kv("uuid", "H1"),
            kv("host_name", "xen-01"),
            kv("power_state", "Running"),
            kv("enabled", "true"),
            kv("tags", "prod"),
            kv("core", "0"),
        ];
        for (m, v) in [
            ("xcp_host_status", 1.0),
            ("xcp_host_cpu_average", 0.42),
            ("xcp_host_cpu_core_usage", 0.5),
            ("xcp_host_uptime_seconds", 3600.0),
            ("xcp_host_memory_total_bytes", 10_000.0),
            ("xcp_host_memory_free_bytes", 4_000.0),
            ("xcp_host_running_vcpus", 8.0),
            ("xcp_host_load_average", 1.25),
            ("xcp_host_power_consumption_watts", 120.0),
            ("xcp_host_unknown", 0.0),
        ] {
            snap.observe(&mk_reading(m, v, now, false, &h_lbls));
        }

        // VM readings (normal VM + control domain + missing uuid).
        snap.observe(&mk_reading("xcp_vm_status", 1.0, now, false, &[]));
        let vm_lbls = [
            kv("uuid", "VM1"),
            kv("vm_name", "app-vm"),
            kv("power_state", "Running"),
            kv("host_id", "H1"),
            kv("host_name", "xen-01"),
            kv("core", "0"),
        ];
        for (m, v) in [
            ("xcp_vm_status", 1.0),
            ("xcp_vm_uptime_seconds", 900.0),
            ("xcp_vm_cpu_usage", 0.25),
            ("xcp_vm_memory_bytes", 4096.0),
            ("xcp_vm_memory_internal_free_bytes", 1024.0),
            ("xcp_vm_power_consumption_watts", 20.0),
            ("xcp_vm_cpu_core_usage", 0.25),
            ("xcp_vm_other", 1.0),
        ] {
            snap.observe(&mk_reading(m, v, now, false, &vm_lbls));
        }
        let dom0 = [
            kv("uuid", "DOM0"),
            kv("vm_name", "Control domain"),
            kv("is_control_domain", "true"),
        ];
        snap.observe(&mk_reading("xcp_vm_cpu_usage", 0.1, now, false, &dom0));

        // Storage Repository (local + shared + missing sr_uuid).
        snap.observe(&mk_reading(
            "xcp_sr_physical_size_bytes",
            1.0,
            now,
            false,
            &[],
        ));
        let sr_lbls = [
            kv("sr_uuid", "SR1"),
            kv("sr_name", "local-lvm"),
            kv("sr_type", "lvm"),
            kv("content_type", "user"),
            kv("host_id", "H1"),
            kv("host_name", "xen-01"),
        ];
        for (m, v) in [
            ("xcp_sr_physical_size_bytes", 100_000.0),
            ("xcp_sr_physical_usage_bytes", 40_000.0),
            ("xcp_sr_virtual_size_bytes", 60_000.0),
            ("xcp_sr_other", 0.0),
        ] {
            snap.observe(&mk_reading(m, v, now, false, &sr_lbls));
        }

        // VDI (attached + missing vdi_uuid).
        snap.observe(&mk_reading(
            "xcp_vdi_virtual_size_bytes",
            1.0,
            now,
            false,
            &[],
        ));
        let vdi_lbls = [
            kv("vdi_uuid", "VDI1"),
            kv("vdi_name", "root-disk"),
            kv("sr_uuid", "SR1"),
            kv("sr_name", "local-lvm"),
            kv("sr_type", "lvm"),
            kv("vm_uuid", "VM1"),
            kv("vm_name", "app-vm"),
        ];
        for (m, v) in [
            ("xcp_vdi_virtual_size_bytes", 20_000.0),
            ("xcp_vdi_physical_usage_bytes", 10_000.0),
            ("xcp_vdi_other", 0.0),
        ] {
            snap.observe(&mk_reading(m, v, now, false, &vdi_lbls));
        }

        assert_eq!(snap.entries.len(), 5);
        assert!(snap.was_read);
    }

    #[tokio::test]
    async fn xcp_ng_flush_and_normalize_series_work_end_to_end_on_live_postgres(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let pool_id = Uuid::new_v4();
        let other_pool_id = Uuid::new_v4();
        let pool_ident = "11223344-5566-7788-99aa-bbccddeeff00";

        let mut tx = pool.begin().await?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'xcp-pool-test', $2)"#,
        )
        .bind(project_id)
        .bind(format!("xcp-pool-proj-{}", project_id.simple()))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"INSERT INTO "XcpNgPool"
               ("_id", "projectId", "name", "slug", "poolIdentifier", "collectionMethod",
                "isArchived", "isAiInvestigationEnabled", "aiRemediationMode", "version", "createdAt", "updatedAt")
               VALUES
               ($1, $2, 'Pool 11223344', 'pool-1', $3, 'Probe', FALSE, FALSE, 'Off', 1, NOW(), NOW()),
               ($4, $2, 'Prod Pool', 'pool-2', '99999999-0000-0000-0000-000000000000', 'Probe', FALSE, FALSE, 'Off', 1, NOW(), NOW())"#,
        )
        .bind(pool_id)
        .bind(project_id)
        .bind(pool_ident)
        .bind(other_pool_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let now = Utc::now();
        let mut snap = XcpNgSnapshot::default();
        snap.name(ReportedNames {
            pool: Some("Prod Pool".to_string()),
            xen_orchestra: Some("XO-Main".to_string()),
        });
        snap.observe(&mk_reading(
            "xcp_host_status",
            1.0,
            now,
            false,
            &[
                kv("uuid", "host-a"),
                kv("host_name", "xen-a"),
                kv("power_state", "Running"),
                kv("enabled", "true"),
            ],
        ));
        snap.observe(&mk_reading(
            "xcp_vm_status",
            1.0,
            now,
            false,
            &[
                kv("uuid", "vm-ran"),
                kv("vm_name", "vm-ran"),
                kv("power_state", "Running"),
            ],
        ));
        let mut inv = XcpNgInventory::default();
        inv.pools.insert(pool_id.to_string(), snap);
        inv.pools
            .insert(Uuid::new_v4().to_string(), XcpNgSnapshot::default());
        assert!(!inv.is_empty());
        inv.flush(&pool, &project_id.to_string()).await;

        // Name collision with other_pool_id yields disambiguated name "Prod Pool (11223344)".
        let updated_name: String =
            sqlx::query_scalar(r#"SELECT "name" FROM "XcpNgPool" WHERE "_id" = $1"#)
                .bind(pool_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(updated_name, "Prod Pool (11223344)");

        // Normalize series: counter->gauge + derived host & vm_stopped_after_running metrics.
        let mut rm = ResourceMetrics {
            resource: None,
            scope_metrics: vec![ScopeMetrics {
                scope: None,
                metrics: vec![
                    OtlpMetric {
                        name: "xcp_host_network_receive_bytes_total".to_string(),
                        description: String::new(),
                        unit: "By".to_string(),
                        data: OtlpMetricData::Sum {
                            data_points: vec![NumberDataPoint {
                                attributes: vec![kv("uuid", "host-a")],
                                value: Some(NumberValue::Double(128.0)),
                                ..NumberDataPoint::default()
                            }],
                            aggregation_temporality: 2,
                            is_monotonic: true,
                        },
                    },
                    OtlpMetric {
                        name: "xcp_host_status".to_string(),
                        description: String::new(),
                        unit: "1".to_string(),
                        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                            attributes: vec![
                                kv("uuid", "host-a"),
                                kv("power_state", "Running"),
                                kv("enabled", "true"),
                            ],
                            value: Some(NumberValue::Double(1.0)),
                            ..NumberDataPoint::default()
                        }]),
                    },
                    OtlpMetric {
                        name: "xcp_vm_status".to_string(),
                        description: String::new(),
                        unit: "1".to_string(),
                        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                            attributes: vec![kv("uuid", "vm-ran"), kv("power_state", "Halted")],
                            value: Some(NumberValue::Double(0.0)),
                            ..NumberDataPoint::default()
                        }]),
                    },
                ],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        };
        normalize_series(
            &pool,
            &project_id.to_string(),
            &pool_id.to_string(),
            pool_ident,
            &mut rm,
        )
        .await;
        assert!(matches!(
            rm.scope_metrics[0].metrics[0].data,
            OtlpMetricData::Gauge(_)
        ));
        let derived_scope = rm.scope_metrics.iter().find(|s| {
            s.scope.as_ref().map(|sc| sc.name.as_str()) == Some(DERIVED_SERIES_SCOPE_NAME)
        });
        assert!(derived_scope.is_some());
        let stopped_metric = derived_scope.and_then(|s| {
            s.metrics
                .iter()
                .find(|m| m.name == "xcp_ng.vm.stopped_after_running")
        });
        assert!(stopped_metric.is_some());

        // Error branches: invalid UUIDs log and recover cleanly.
        let mut bad_rm = rm.clone();
        normalize_series(&pool, "bad-uuid", "bad-uuid", pool_ident, &mut bad_rm).await;
        let mut bad_inv = XcpNgInventory::default();
        let mut bad_snap = XcpNgSnapshot::default();
        bad_snap.name(ReportedNames {
            pool: Some("X".to_string()),
            xen_orchestra: None,
        });
        bad_snap.observe(&mk_reading(
            "xcp_host_status",
            1.0,
            now,
            false,
            &[kv("uuid", "h-err")],
        ));
        bad_inv.pools.insert("bad-uuid".to_string(), bad_snap);
        bad_inv.flush(&pool, "bad-uuid").await;

        // Enabled throttle exercises the entity-key & fingerprint closures plus commit/skip/release.
        let mut throttled_snap = XcpNgSnapshot::default();
        throttled_snap.observe(&mk_reading(
            "xcp_vm_status",
            1.0,
            now,
            false,
            &[
                kv("uuid", "vm-throttled"),
                kv("vm_name", "throttled"),
                kv("power_state", "Running"),
            ],
        ));
        let entries: Vec<XcpNgEntry> = throttled_snap.entries.into_values().collect();
        let throttle = SnapshotThrottle::new(60_000, None);
        flush_resources_with(
            &pool,
            &project_id.to_string(),
            &pool_id.to_string(),
            entries.clone(),
            &throttle,
        )
        .await;
        // Second identical flush is suppressed by the L1 throttle window.
        flush_resources_with(
            &pool,
            &project_id.to_string(),
            &pool_id.to_string(),
            entries.clone(),
            &throttle,
        )
        .await;
        // Write failure releases the claim cleanly.
        flush_resources_with(&pool, "bad-uuid", &pool_id.to_string(), entries, &throttle).await;
        Ok(())
    }
}
