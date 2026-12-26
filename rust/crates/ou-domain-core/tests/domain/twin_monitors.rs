//! Monitors, their timelines, templates and their changes, groups, probes
//! and packet captures, on PostgreSQL through `PgCoreStore` (see `twin.rs`).
//!
//! What a test seeds is written as Node keeps it: a monitor status, probe,
//! template, group or capture by the statements below, a monitor through the
//! store. A monitor status or label a record names is made when
//! it is first named, unless the test seeded it,
//! as a project's own would be; a status a status event names is operational
//! as the event says. Kept here and laid over what the database answers:
//! what Node keeps in no table (a monitor's suggested cloud resources, when a
//! template last synced, how often a change was retried, what a probe tells
//! Valkey), and a name of a record still kept in memory (a monitor's or
//! capture's network device, and a capture's probe when no probe row was
//! seeded). Audited changes go to the store and are kept here too, as
//! Node keeps its audit log in ClickHouse, not in these tables.

use super::{key, sql, Seed, TwinStore};
use ou_db_pg::InteractionProps;
use ou_domain_core::monitor_uptime::{Span, StatusPeriod};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::CloudEndpointName;
use ou_domain_core::{
    AuditLogEntry, AutoImportRuleRecord, CloudEndpointSuggestion, DomainError, GlobalProbeMove,
    GlobalRunnerRecord, InMemoryCoreStore, MonitorGroupRecord, MonitorProbeTelemetry,
    MonitorRecord, MonitorStatusRecord, MonitorStatusTimelineRow, MonitorStore,
    MonitorTemplateChangeRecord, MonitorTemplateRecord, PacketCaptureRecord, ProbeRecord,
    SeriesOpenRecord,
};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// A monitor-area record written before the store was next read.
pub(super) enum MonitorSeed {
    Status(MonitorStatusRecord),
    Probe(ProbeRecord),
    Template(MonitorTemplateRecord),
    Monitor(MonitorRecord),
    /// The monitors a template lists, made to name it.
    TemplateLinks(MonitorTemplateRecord),
    Group(MonitorGroupRecord),
    Capture(PacketCaptureRecord),
    AutoImportRule(AutoImportRuleRecord),
}

/// What a test last wrote of each monitor-area record, for the fields
/// Node keeps in no table and the names of records still kept in memory.
#[derive(Default)]
pub(super) struct MonitorsWritten {
    monitors: HashMap<String, MonitorRecord>,
    templates: HashMap<String, MonitorTemplateRecord>,
    changes: HashMap<String, MonitorTemplateChangeRecord>,
    probes: HashMap<String, ProbeRecord>,
    captures: HashMap<String, PacketCaptureRecord>,
}

impl MonitorSeed {
    /// After projects: statuses, probes and templates, then the monitors
    /// that name them, then what names monitors.
    pub(super) const fn rank(&self) -> u8 {
        match self {
            Self::Status(_) | Self::Probe(_) | Self::Template(_) => 3,
            Self::Monitor(_) => 5,
            Self::TemplateLinks(_)
            | Self::Group(_)
            | Self::Capture(_)
            | Self::AutoImportRule(_) => 6,
        }
    }

    pub(super) fn note(&self, written: &mut MonitorsWritten) {
        match self {
            Self::Probe(probe) => {
                written.probes.insert(key(&probe.id), probe.clone());
            }
            Self::Template(template) => {
                written
                    .templates
                    .insert(key(&template.id), template.clone());
            }
            Self::Monitor(monitor) => {
                written.monitors.insert(key(&monitor.id), monitor.clone());
            }
            Self::Capture(capture) => {
                written.captures.insert(key(&capture.id), capture.clone());
            }
            Self::Status(_) | Self::TemplateLinks(_) | Self::Group(_) | Self::AutoImportRule(_) => {
            }
        }
    }

    pub(super) fn into_memory(self, memory: &InMemoryCoreStore) {
        match self {
            Self::Status(status) => memory.insert_monitor_status(status),
            Self::Probe(probe) => memory.insert_probe(probe),
            Self::Template(template) => memory.insert_monitor_template(template),
            Self::Monitor(monitor) => memory.insert_monitor(monitor),
            Self::Group(group) => memory.insert_monitor_group(group),
            Self::Capture(capture) => memory.insert_packet_capture(capture),
            Self::AutoImportRule(rule) => memory.insert_auto_import_rule(rule),
            Self::TemplateLinks(_) => {}
        }
    }

    pub(super) async fn into_postgres(self, store: &PgCoreStore) -> Result<(), DomainError> {
        let pool = store.pool();
        match self {
            Self::Status(status) => seed_status(pool, &status).await,
            Self::Probe(probe) => seed_probe(pool, &probe).await,
            Self::Template(template) => {
                seed_template(pool, &template).await?;
                ensure_labels(pool, &template.project_id, &template.label_ids).await?;
                store.upsert_monitor_template(template).await
            }
            Self::Monitor(monitor) => write_monitor(store, monitor).await,
            Self::TemplateLinks(template) => link_template(pool, &template).await,
            Self::Group(group) => seed_group(pool, &group).await,
            Self::Capture(capture) => seed_capture(pool, &capture).await,
            Self::AutoImportRule(rule) => seed_auto_import_rule(pool, &rule).await,
        }
    }
}

/// A UUID, or a refusal like the store's of a record that names none.
fn uuid(id: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(id.trim()).map_err(|e| DomainError::BadData(e.to_string()))
}

/// Status `status` of `project`, made the first time it is named, as a
/// project's own statuses are; `operational` says whether a monitor in it
/// is up, when the record naming it says.
async fn ensure_status(
    pool: &PgPool,
    status: &str,
    project: &str,
    operational: Option<bool>,
) -> Result<(), DomainError> {
    let (Ok(id), Ok(project)) = (uuid(status), uuid(project)) else {
        return Ok(());
    };
    let name = format!("Status {}", id.simple());
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color",
           "isOperationalState", "isOfflineState", "priority", "version", "createdAt",
           "updatedAt") VALUES ($1, $2, $3, $4, '#2ecc71', COALESCE($5, true),
           NOT COALESCE($5, true), 1, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET
           "isOperationalState" = COALESCE($5, "MonitorStatus"."isOperationalState"),
           "isOfflineState" = CASE WHEN $5 IS NOT NULL THEN NOT $5 ELSE "MonitorStatus"."isOfflineState" END"#,
    )
    .bind(id)
    .bind(project)
    .bind(&name)
    .bind(ou_db_pg::Slug::get_slug(&name, Some(100)))
    .bind(operational)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

/// A monitor status as a project's statuses are written.
async fn seed_status(pool: &PgPool, status: &MonitorStatusRecord) -> Result<(), DomainError> {
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color",
           "isOperationalState", "isOfflineState", "priority", "version", "createdAt",
           "updatedAt") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET
           "name" = EXCLUDED."name",
           "color" = EXCLUDED."color",
           "isOperationalState" = EXCLUDED."isOperationalState",
           "isOfflineState" = EXCLUDED."isOfflineState",
           "priority" = EXCLUDED."priority""#,
    )
    .bind(uuid(&status.id)?)
    .bind(uuid(&status.project_id)?)
    .bind(&status.name)
    .bind(ou_db_pg::Slug::get_slug(&status.name, Some(100)))
    .bind(&status.color)
    .bind(status.is_operational_state)
    .bind(status.is_offline_state)
    .bind(i32::try_from(status.priority).map_err(|e| DomainError::BadData(e.to_string()))?)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

/// The labels `labels` of `project`, made the first time they are named.
async fn ensure_labels(pool: &PgPool, project: &str, labels: &[String]) -> Result<(), DomainError> {
    let Ok(project) = uuid(project) else {
        return Ok(());
    };
    for label in labels {
        let Ok(id) = uuid(label) else { continue };
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version",
               "createdAt", "updatedAt") VALUES ($1, $2, 'Label', 'label', '#000000', 1, now(),
               now()) ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(id)
        .bind(project)
        .execute(pool)
        .await
        .map_err(sql)?;
    }
    Ok(())
}

/// A probe as its create writes one, with a key of its own.
async fn seed_probe(pool: &PgPool, probe: &ProbeRecord) -> Result<(), DomainError> {
    let project = probe.project_id.as_deref().map(uuid).transpose()?;
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "projectId",
           "isGlobalProbe", "connectionStatus", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, '1.0.0', $5, $6, $7, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
           "projectId" = EXCLUDED."projectId", "isGlobalProbe" = EXCLUDED."isGlobalProbe",
           "connectionStatus" = EXCLUDED."connectionStatus""#,
    )
    .bind(uuid(&probe.id)?)
    .bind(Uuid::new_v4().simple().to_string())
    .bind(&probe.name)
    .bind(ou_db_pg::Slug::get_slug(&probe.name, Some(100)))
    .bind(project)
    .bind(probe.is_global_probe)
    .bind(&probe.connection_status)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

/// A template as its create writes one: of Manual monitors, as no test asks
/// what a template makes.
async fn seed_template(pool: &PgPool, template: &MonitorTemplateRecord) -> Result<(), DomainError> {
    let monitor_type = if template.monitor_type.is_empty() {
        "API"
    } else {
        template.monitor_type.as_str()
    };
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "projectId", "templateName", "slug",
           "monitorType", "monitorSteps", "monitoringInterval", "minimumProbeAgreement",
           "customFields", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET
           "templateName" = EXCLUDED."templateName",
           "monitorType" = EXCLUDED."monitorType",
           "monitorSteps" = EXCLUDED."monitorSteps",
           "monitoringInterval" = EXCLUDED."monitoringInterval",
           "minimumProbeAgreement" = EXCLUDED."minimumProbeAgreement",
           "customFields" = EXCLUDED."customFields""#,
    )
    .bind(uuid(&template.id)?)
    .bind(uuid(&template.project_id)?)
    .bind(&template.name)
    .bind(ou_db_pg::Slug::get_slug(&template.name, Some(100)))
    .bind(monitor_type)
    .bind(template.monitor_steps.clone())
    .bind(template.monitoring_interval.clone())
    .bind(template.minimum_probe_agreement)
    .bind(template.custom_fields.clone())
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

async fn seed_auto_import_rule(
    pool: &PgPool,
    rule: &AutoImportRuleRecord,
) -> Result<(), DomainError> {
    let tid = rule.monitor_template_id.as_deref().map(uuid).transpose()?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceAutoImportRule" ("_id", "projectId", "name", "isExclusion",
           "monitorTemplateId", "isEnabled", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, true, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET
           "name" = EXCLUDED."name",
           "isExclusion" = EXCLUDED."isExclusion",
           "monitorTemplateId" = EXCLUDED."monitorTemplateId""#,
    )
    .bind(uuid(&rule.id)?)
    .bind(uuid(&rule.project_id)?)
    .bind(&rule.name)
    .bind(rule.is_exclusion)
    .bind(tid)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

/// The monitors `template` lists, made to name it, as linking does.
async fn link_template(pool: &PgPool, template: &MonitorTemplateRecord) -> Result<(), DomainError> {
    let linked: Vec<Uuid> = template
        .linked_monitor_ids
        .iter()
        .filter_map(|id| uuid(id).ok())
        .collect();
    sqlx::query(r#"UPDATE "Monitor" SET "monitorTemplateId" = $1 WHERE "_id" = ANY($2)"#)
        .bind(uuid(&template.id)?)
        .bind(&linked)
        .execute(pool)
        .await
        .map_err(sql)?;
    Ok(())
}

/// A group as its create writes one, with a resource for each monitor it
/// lists that exists, in the order listed, and its labels: what it held
/// before is replaced, as a seed replaces a record in memory.
async fn seed_group(pool: &PgPool, group: &MonitorGroupRecord) -> Result<(), DomainError> {
    let id = uuid(&group.id)?;
    let project = uuid(&group.project_id)?;
    sqlx::query(
        r#"INSERT INTO "MonitorGroup" ("_id", "projectId", "name", "slug", "version",
           "createdAt", "updatedAt") VALUES ($1, $2, $3, $4, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name""#,
    )
    .bind(id)
    .bind(project)
    .bind(&group.name)
    .bind(ou_db_pg::Slug::get_slug(&group.name, Some(100)))
    .execute(pool)
    .await
    .map_err(sql)?;
    for held in ["MonitorGroupResource", "MonitorGroupLabel"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DELETE FROM "{held}" WHERE "monitorGroupId" = $1"#
        )))
        .bind(id)
        .execute(pool)
        .await
        .map_err(sql)?;
    }
    for monitor in group.monitor_ids.iter().filter_map(|m| uuid(m).ok()) {
        sqlx::query(
            r#"INSERT INTO "MonitorGroupResource" ("projectId", "monitorGroupId", "monitorId",
               "version", "createdAt", "updatedAt")
               SELECT $1, $2, m."_id", 1, clock_timestamp(), clock_timestamp()
               FROM "Monitor" m WHERE m."_id" = $3"#,
        )
        .bind(project)
        .bind(id)
        .bind(monitor)
        .execute(pool)
        .await
        .map_err(sql)?;
    }
    ensure_labels(pool, &group.project_id, &group.label_ids).await?;
    for label in group.label_ids.iter().filter_map(|l| uuid(l).ok()) {
        sqlx::query(
            r#"INSERT INTO "MonitorGroupLabel" ("monitorGroupId", "labelId") VALUES ($1, $2)
               ON CONFLICT DO NOTHING"#,
        )
        .bind(id)
        .bind(label)
        .execute(pool)
        .await
        .map_err(sql)?;
    }
    Ok(())
}

/// `monitor` written through the store, with the status and labels it names,
/// and without its network device, which is kept in memory.
async fn write_monitor(store: &PgCoreStore, monitor: MonitorRecord) -> Result<(), DomainError> {
    let pool = store.pool();
    ensure_status(
        pool,
        &monitor.current_monitor_status_id,
        &monitor.project_id,
        None,
    )
    .await?;
    ensure_labels(pool, &monitor.project_id, &monitor.label_ids).await?;
    store
        .upsert_monitor(MonitorRecord {
            network_device_id: None,
            ..monitor
        })
        .await
}

/// A capture as Node's services leave one, without its network device,
/// which is kept in memory, and without a probe or a file that has no row.
async fn seed_capture(pool: &PgPool, capture: &PacketCaptureRecord) -> Result<(), DomainError> {
    sqlx::query(
        r#"INSERT INTO "PacketCapture" ("_id", "projectId", "name", "interfaceName", "bpfFilter",
           "probeId", "status", "packetCount", "stopRequestedAt", "fileId", "version",
           "createdAt", "updatedAt")
           VALUES ($1, $2, NULLIF($3, ''), $4, NULLIF($5, ''),
           (SELECT "_id" FROM "Probe" WHERE "_id" = $6), $7, $8, $9,
           (SELECT "_id" FROM "File" WHERE "_id" = $10), 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET "name" = EXCLUDED."name",
           "interfaceName" = EXCLUDED."interfaceName", "bpfFilter" = EXCLUDED."bpfFilter",
           "probeId" = EXCLUDED."probeId", "status" = EXCLUDED."status",
           "packetCount" = EXCLUDED."packetCount", "stopRequestedAt" = EXCLUDED."stopRequestedAt",
           "fileId" = EXCLUDED."fileId""#,
    )
    .bind(uuid(&capture.id)?)
    .bind(uuid(&capture.project_id)?)
    .bind(&capture.name)
    .bind(&capture.interface_name)
    .bind(&capture.bpf_filter)
    .bind(uuid(&capture.probe_id).ok())
    .bind(&capture.status)
    .bind(i32::try_from(capture.packet_count).map_err(|e| DomainError::BadData(e.to_string()))?)
    .bind(
        capture
            .stop_requested_at_ms
            .and_then(chrono::DateTime::<chrono::Utc>::from_timestamp_millis),
    )
    .bind(capture.file_id.as_deref().and_then(|file| uuid(file).ok()))
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

impl TwinStore {
    pub fn insert_monitor_status(&self, status: MonitorStatusRecord) {
        self.seed(Seed::Monitors(MonitorSeed::Status(status)));
    }

    pub fn insert_monitor(&self, monitor: MonitorRecord) {
        self.seed(Seed::Monitors(MonitorSeed::Monitor(monitor)));
    }

    pub fn insert_monitor_template(&self, template: MonitorTemplateRecord) {
        self.seed(Seed::Monitors(MonitorSeed::Template(template.clone())));
        self.seed(Seed::Monitors(MonitorSeed::TemplateLinks(template)));
    }

    pub fn insert_monitor_group(&self, group: MonitorGroupRecord) {
        self.seed(Seed::Monitors(MonitorSeed::Group(group)));
    }

    pub fn insert_probe(&self, probe: ProbeRecord) {
        self.seed(Seed::Monitors(MonitorSeed::Probe(probe)));
    }

    pub fn insert_packet_capture(&self, capture: PacketCaptureRecord) {
        self.seed(Seed::Monitors(MonitorSeed::Capture(capture)));
    }

    pub fn insert_auto_import_rule(&self, rule: AutoImportRuleRecord) {
        self.seed(Seed::Monitors(MonitorSeed::AutoImportRule(rule)));
    }

    fn note(&self, seed: &MonitorSeed) {
        if let Some(mut written) = self.written() {
            seed.note(&mut written.monitors);
        }
    }

    fn overlay_monitor(&self, mut monitor: MonitorRecord) -> MonitorRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.monitors.monitors.get(&key(&monitor.id)).cloned())
        {
            monitor.suggested_cloud_resources = seeded.suggested_cloud_resources;
            monitor.network_device_id = seeded.network_device_id;
        }
        monitor
    }

    fn overlay_template(&self, mut template: MonitorTemplateRecord) -> MonitorTemplateRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.monitors.templates.get(&key(&template.id)).cloned())
        {
            template.last_synced_at_ms = seeded.last_synced_at_ms;
        }
        template
    }

    fn overlay_change(
        &self,
        mut change: MonitorTemplateChangeRecord,
    ) -> MonitorTemplateChangeRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.monitors.changes.get(&key(&change.id)).cloned())
        {
            change.retry_count = seeded.retry_count;
        }
        change
    }

    fn overlay_probe(&self, mut probe: ProbeRecord) -> ProbeRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.monitors.probes.get(&key(&probe.id)).cloned())
        {
            probe.device_poll_capacity = seeded.device_poll_capacity;
            probe.active_device_polls = seeded.active_device_polls;
            probe.self_checks = seeded.self_checks;
            probe.key_refusal = seeded.key_refusal;
            probe.recent_problems = seeded.recent_problems;
        }
        probe
    }

    fn overlay_capture(&self, mut capture: PacketCaptureRecord) -> PacketCaptureRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.monitors.captures.get(&key(&capture.id)).cloned())
        {
            capture.probe_id = seeded.probe_id;
            capture.network_device_id = seeded.network_device_id;
        }
        capture
    }
}

#[async_trait::async_trait]
impl MonitorStore for TwinStore {
    async fn get_monitor(&self, id: &str) -> Result<Option<MonitorRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_monitor(id).await;
        };
        Ok(pg.get_monitor(id).await?.map(|m| self.overlay_monitor(m)))
    }

    async fn list_monitors_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.list_monitors_in_project(project_id).await;
        };
        let monitors = pg.list_monitors_in_project(project_id).await?;
        Ok(monitors
            .into_iter()
            .map(|m| self.overlay_monitor(m))
            .collect())
    }

    async fn list_monitors_by_name(
        &self,
        project_id: &str,
        monitor_types: &[&str],
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            let memory = &self.memory;
            return memory
                .list_monitors_by_name(project_id, monitor_types)
                .await;
        };
        let monitors = pg.list_monitors_by_name(project_id, monitor_types).await?;
        Ok(monitors
            .into_iter()
            .map(|m| self.overlay_monitor(m))
            .collect())
    }

    async fn count_active_monitors(&self, project_id: &str) -> Result<u64, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.count_active_monitors(project_id).await;
        };
        pg.count_active_monitors(project_id).await
    }

    async fn upsert_monitor(&self, monitor: MonitorRecord) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.upsert_monitor(monitor).await;
        };
        self.note(&MonitorSeed::Monitor(monitor.clone()));
        write_monitor(pg, monitor).await
    }

    async fn get_monitor_status(
        &self,
        project_id: &str,
        status_id: &str,
    ) -> Result<Option<MonitorStatusRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_monitor_status(project_id, status_id).await;
        };
        pg.get_monitor_status(project_id, status_id).await
    }

    async fn list_monitor_statuses(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorStatusRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.list_monitor_statuses(project_id).await;
        };
        pg.list_monitor_statuses(project_id).await
    }

    async fn check_caller_can_read_monitor_timeline(
        &self,
        project_id: &str,
        monitor_id: &str,
        props: &InteractionProps,
    ) -> Result<bool, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory
                .check_caller_can_read_monitor_timeline(project_id, monitor_id, props)
                .await;
        };
        pg.check_caller_can_read_monitor_timeline(project_id, monitor_id, props)
            .await
    }

    async fn find_series_open_records(
        &self,
        project_id: &str,
        monitor_id: &str,
        kind: &str,
        fingerprints: &[String],
        props: &InteractionProps,
    ) -> Result<Vec<SeriesOpenRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory
                .find_series_open_records(project_id, monitor_id, kind, fingerprints, props)
                .await;
        };
        pg.find_series_open_records(project_id, monitor_id, kind, fingerprints, props)
            .await
    }

    async fn list_monitor_probe_telemetry(
        &self,
        project_id: &str,
        monitor_ids: &[String],
    ) -> Result<Vec<MonitorProbeTelemetry>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory
                .list_monitor_probe_telemetry(project_id, monitor_ids)
                .await;
        };
        pg.list_monitor_probe_telemetry(project_id, monitor_ids)
            .await
    }

    async fn suggest_cloud_resources_for_monitor(
        &self,
        project_id: &str,
        monitor_id: &str,
        names: &[CloudEndpointName],
        props: &InteractionProps,
    ) -> Result<Vec<CloudEndpointSuggestion>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory
                .suggest_cloud_resources_for_monitor(project_id, monitor_id, names, props)
                .await;
        };
        let found = pg
            .suggest_cloud_resources_for_monitor(project_id, monitor_id, names, props)
            .await?;
        if !found.is_empty() {
            return Ok(found);
        }
        Ok(self
            .written()
            .and_then(|w| w.monitors.monitors.get(&key(monitor_id)).cloned())
            .map(|m| {
                m.suggested_cloud_resources
                    .into_iter()
                    .map(|cid| CloudEndpointSuggestion {
                        cloud_resource_id: cid.clone(),
                        name: cid,
                        resource_type: "cloud_resource".to_string(),
                        provider: "AWS".to_string(),
                        endpoint: String::new(),
                        via: None,
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn list_template_blocking_references(
        &self,
        project_id: &str,
        template_id: &str,
    ) -> Result<(Vec<String>, Vec<String>), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory
                .list_template_blocking_references(project_id, template_id)
                .await;
        };
        pg.list_template_blocking_references(project_id, template_id)
            .await
    }

    async fn get_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Option<AutoImportRuleRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_auto_import_rule(project_id, rule_id).await;
        };
        pg.get_auto_import_rule(project_id, rule_id).await
    }

    async fn list_monitor_ids_of_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory
                .list_monitor_ids_of_auto_import_rule(project_id, rule_id)
                .await;
        };
        pg.list_monitor_ids_of_auto_import_rule(project_id, rule_id)
            .await
    }

    async fn list_monitor_timeline(
        &self,
        monitor_id: &str,
    ) -> Result<Vec<MonitorStatusTimelineRow>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.list_monitor_timeline(monitor_id).await;
        };
        pg.list_monitor_timeline(monitor_id).await
    }

    async fn list_status_periods(
        &self,
        monitor_ids: &[String],
        span: Span,
    ) -> Result<Vec<StatusPeriod>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.list_status_periods(monitor_ids, span).await;
        };
        pg.list_status_periods(monitor_ids, span).await
    }

    async fn save_monitor_timeline(
        &self,
        monitor_id: &str,
        rows: Vec<MonitorStatusTimelineRow>,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.save_monitor_timeline(monitor_id, rows).await;
        };
        for row in &rows {
            ensure_status(
                pg.pool(),
                &row.monitor_status_id,
                &row.project_id,
                Some(row.is_operational),
            )
            .await?;
        }
        pg.save_monitor_timeline(monitor_id, rows).await
    }

    async fn set_current_monitor_status(
        &self,
        monitor_id: &str,
        status_id: &str,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory
                .set_current_monitor_status(monitor_id, status_id)
                .await;
        };
        pg.set_current_monitor_status(monitor_id, status_id).await
    }

    async fn latest_monitor_timeline_row(
        &self,
        monitor_id: &str,
    ) -> Result<Option<MonitorStatusTimelineRow>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.latest_monitor_timeline_row(monitor_id).await;
        };
        pg.latest_monitor_timeline_row(monitor_id).await
    }

    async fn append_monitor_timeline_row(
        &self,
        ends: Option<&str>,
        row: MonitorStatusTimelineRow,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.append_monitor_timeline_row(ends, row).await;
        };
        ensure_status(
            pg.pool(),
            &row.monitor_status_id,
            &row.project_id,
            Some(row.is_operational),
        )
        .await?;
        pg.append_monitor_timeline_row(ends, row).await
    }

    async fn get_monitor_template(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_monitor_template(id).await;
        };
        Ok(pg
            .get_monitor_template(id)
            .await?
            .map(|t| self.overlay_template(t)))
    }

    async fn upsert_monitor_template(
        &self,
        template: MonitorTemplateRecord,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.upsert_monitor_template(template).await;
        };
        self.note(&MonitorSeed::Template(template.clone()));
        ensure_labels(pg.pool(), &template.project_id, &template.label_ids).await?;
        pg.upsert_monitor_template(template).await
    }

    async fn get_monitor_template_change(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateChangeRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_monitor_template_change(id).await;
        };
        Ok(pg
            .get_monitor_template_change(id)
            .await?
            .map(|c| self.overlay_change(c)))
    }

    async fn list_monitor_template_changes(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorTemplateChangeRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.list_monitor_template_changes(project_id).await;
        };
        let changes = pg.list_monitor_template_changes(project_id).await?;
        Ok(changes
            .into_iter()
            .map(|c| self.overlay_change(c))
            .collect())
    }

    async fn upsert_monitor_template_change(
        &self,
        change: MonitorTemplateChangeRecord,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.upsert_monitor_template_change(change).await;
        };
        if let Some(mut written) = self.written() {
            written
                .monitors
                .changes
                .insert(key(&change.id), change.clone());
        }
        pg.upsert_monitor_template_change(change).await
    }

    async fn get_monitor_group(&self, id: &str) -> Result<Option<MonitorGroupRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_monitor_group(id).await;
        };
        pg.get_monitor_group(id).await
    }

    async fn get_probe(&self, id: &str) -> Result<Option<ProbeRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_probe(id).await;
        };
        Ok(pg.get_probe(id).await?.map(|p| self.overlay_probe(p)))
    }

    async fn list_probes(&self) -> Result<Vec<ProbeRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.list_probes().await;
        };
        let probes = pg.list_probes().await?;
        Ok(probes.into_iter().map(|p| self.overlay_probe(p)).collect())
    }

    async fn list_global_runners(&self) -> Result<Vec<GlobalRunnerRecord>, DomainError> {
        match self.pg().await? {
            Some(pg) => pg.list_global_runners().await,
            None => self.memory.list_global_runners().await,
        }
    }

    async fn get_probe_device_poll_demand(
        &self,
        probe_id: &str,
    ) -> Result<(u64, f64), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_probe_device_poll_demand(probe_id).await;
        };
        pg.get_probe_device_poll_demand(probe_id).await
    }

    async fn get_packet_capture(
        &self,
        project_id: &str,
        capture_id: &str,
    ) -> Result<Option<PacketCaptureRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory.get_packet_capture(project_id, capture_id).await;
        };
        Ok(pg
            .get_packet_capture(project_id, capture_id)
            .await?
            .map(|c| self.overlay_capture(c)))
    }

    async fn record_audit_log(&self, entry: AuditLogEntry) -> Result<u64, DomainError> {
        if let Some(pg) = self.pg().await? {
            pg.record_audit_log(entry.clone()).await?;
        }
        self.memory.record_audit_log(entry).await
    }

    async fn list_audit_logs(&self) -> Result<Vec<AuditLogEntry>, DomainError> {
        self.memory.list_audit_logs().await
    }

    async fn move_global_probe_monitors(
        &self,
        from: &str,
        to: &str,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<GlobalProbeMove, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory
                .move_global_probe_monitors(from, to, at_ms, by_user)
                .await;
        };
        pg.move_global_probe_monitors(from, to, at_ms, by_user)
            .await
    }

    async fn count_monitors_without_probe(
        &self,
        probe: &str,
        monitor_types: &[&str],
    ) -> Result<u64, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory
                .count_monitors_without_probe(probe, monitor_types)
                .await;
        };
        pg.count_monitors_without_probe(probe, monitor_types).await
    }

    async fn add_probe_to_monitors(
        &self,
        probe: &str,
        monitor_types: &[&str],
        limit: u32,
        at_ms: i64,
        by_user: Option<&str>,
    ) -> Result<Vec<String>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory
                .add_probe_to_monitors(probe, monitor_types, limit, at_ms, by_user)
                .await;
        };
        pg.add_probe_to_monitors(probe, monitor_types, limit, at_ms, by_user)
            .await
    }

    async fn request_packet_capture_stop(
        &self,
        project_id: &str,
        capture_id: &str,
        at_ms: i64,
    ) -> Result<Option<i64>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory
                .request_packet_capture_stop(project_id, capture_id, at_ms)
                .await;
        };
        pg.request_packet_capture_stop(project_id, capture_id, at_ms)
            .await
    }
}
