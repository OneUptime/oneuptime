//! A database found running as a Kubernetes workload, or as Docker or Podman containers (Node's
//! `DatabaseServerService.upsertWorkloadDatabase`, with what of `DatabaseServerEndpointService` and
//! `DatabaseServerEntityKeys` it writes through).
//!
//! A workload's row is found by its `workloadIdentifier`; else adopted from the row of the same
//! workload stored under another engine of its family; else from the row application traces made
//! for its Service DNS names, when exactly one row owns its global aliases and that row is no
//! other workload's; else created, when the caller may. Then its aliases are claimed (one another
//! row owns is skipped - unless that row is a workload that is gone, or an untouched duplicate
//! application traces made), the ones it no longer produces released, its member keys merged,
//! its workload columns and liveness written, the engine its image names weighed, and a row
//! discovery archived restored.
//!
//! Every write is a raw, hook-free statement, as Node's were (`updateColumnsByIdWithoutHooks`),
//! and nothing here fails the run that called it: a workload that cannot be written is logged and
//! answered with none. A row made here takes its project's label and owner rules and its Created
//! feed item, as Node's create gave it them.

use crate::database_servers::{
    Claim, DatabaseServerRow, DatabaseServerWrites, DATABASE_SERVER_FEED,
};
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_databases::endpoint::{parse_endpoint, server_display_name, DatabaseEndpoint, Named, Scope};
use ou_databases::evidence::{
    decide as decide_engine, has_generated_name, rename_for, Evidence, NameSource,
};
use ou_databases::system::{family_of, normalize as normalize_engine};
use ou_databases::text::{first_units, trim as js_trim};
use ou_db_pg::Slug;
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{create_feed_item, FeedItem, GREEN_500};
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, queue_rules_of_discovered_resource,
};
use serde_json::{Map, Value};
use sqlx::types::Uuid;
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The most a short text column holds (`ColumnLength.ShortText`).
const SHORT_TEXT_LENGTH: usize = 100;

/// The most a long text column holds (`ColumnLength.LongText`).
const LONG_TEXT_LENGTH: usize = 500;

/// `MAX_WORKLOAD_ALIASES`: endpoint aliases one workload may claim per discovery run.
const MAX_WORKLOAD_ALIASES: usize = 100;

/// `WORKLOAD_GONE_MINUTES`.
const WORKLOAD_GONE_MINUTES: i64 = 60;

/// `WORKLOAD_ALIAS_RELEASE_MINUTES`: a "workload" alias its workload stopped producing goes once
/// it has not been produced for this long.
const WORKLOAD_ALIAS_RELEASE_MINUTES: i64 = 120;

/// `WORKLOAD_REFRESH_MINUTES`: a row whose columns would be written back unchanged is rewritten
/// only once this long has passed since it was last written.
const WORKLOAD_REFRESH_MINUTES: i64 = 15;

/// `ENDPOINT_MATCH_REFRESH_SECONDS`.
const ENDPOINT_MATCH_REFRESH_SECONDS: i64 = 60 * 60;

/// `MANUAL_RESTORE_GRACE_DAYS`.
const MANUAL_RESTORE_GRACE_DAYS: i64 = 30;

/// `DEFAULT_MEMBER_KEY_MAX_AGE_DAYS`, `DEFAULT_MEMBER_KEY_MAX_COUNT`.
const MEMBER_KEY_MAX_AGE_DAYS: i64 = 30;
const MEMBER_KEY_MAX_COUNT: usize = 200;

/// `UNTOUCHED_DATABASE_SERVER_PREDICATE`: nobody looked after the row `ds`.
const UNTOUCHED_DATABASE_SERVER_PREDICATE: &str = r#"ds."retainTelemetryDataForDays" IS NULL
            AND (ds."telemetryRetentionConfig" IS NULL OR ds."telemetryRetentionConfig"::text IN ('null', '{}'))
            AND NOT EXISTS (
              SELECT 1 FROM "DatabaseServerLabel" l
              INNER JOIN "Label" lbl ON lbl."_id" = l."labelId"
              WHERE l."databaseServerId" = ds."_id"
                AND lbl."projectId" = ds."projectId"
                AND lbl."deletedAt" IS NULL
                AND NOT (COALESCE(ds."automaticAssignments" -> 'labelIds', '[]'::jsonb) @> jsonb_build_array(l."labelId"::text))
            )
            AND NOT EXISTS (
              SELECT 1 FROM "DatabaseServerOwnerUser" ou
              WHERE ou."databaseServerId" = ds."_id"
                AND ou."projectId" = ds."projectId"
                AND ou."deletedAt" IS NULL
                AND NOT (COALESCE(ds."automaticAssignments" -> 'ownerUserIds', '[]'::jsonb) @> jsonb_build_array(ou."userId"::text))
            )
            AND NOT EXISTS (
              SELECT 1 FROM "DatabaseServerOwnerTeam" ot
              WHERE ot."databaseServerId" = ds."_id"
                AND ot."projectId" = ds."projectId"
                AND ot."deletedAt" IS NULL
                AND NOT (COALESCE(ds."automaticAssignments" -> 'ownerTeamIds', '[]'::jsonb) @> jsonb_build_array(ot."teamId"::text))
            )
            AND NOT EXISTS (
              SELECT 1 FROM "IncidentDatabaseServer" ids
              INNER JOIN "Incident" i ON i."_id" = ids."incidentId"
              WHERE ids."databaseServerId" = ds."_id"
                AND i."projectId" = ds."projectId"
                AND i."deletedAt" IS NULL
            )
            AND NOT EXISTS (
              SELECT 1 FROM "AlertDatabaseServer" ads
              INNER JOIN "Alert" a ON a."_id" = ads."alertId"
              WHERE ads."databaseServerId" = ds."_id"
                AND a."projectId" = ds."projectId"
                AND a."deletedAt" IS NULL
            )
            AND NOT EXISTS (
              SELECT 1 FROM "ScheduledMaintenanceDatabaseServer" sds
              INNER JOIN "ScheduledMaintenance" sm ON sm."_id" = sds."scheduledMaintenanceId"
              WHERE sds."databaseServerId" = ds."_id"
                AND sm."projectId" = ds."projectId"
                AND sm."deletedAt" IS NULL
            )
            AND NOT EXISTS (
              SELECT 1 FROM "DatabaseServerEndpoint" e
              WHERE e."databaseServerId" = ds."_id"
                AND e."projectId" = ds."projectId"
                AND e."source" = 'user'
                AND e."deletedAt" IS NULL
            )"#;

/// What found a workload's database (`DatabaseServerDiscoverySource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkloadSource {
    /// A database workload on a monitored Kubernetes cluster.
    Kubernetes,
    /// A database container on a monitored Docker host.
    Docker,
    /// A database container on a monitored Podman host.
    Podman,
}

impl WorkloadSource {
    /// Its word in `discoverySource`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kubernetes => "kubernetes",
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }

    /// `getDatabaseServerDiscoverySourceLabel`.
    fn label(self) -> &'static str {
        match self {
            Self::Kubernetes => "Kubernetes",
            Self::Docker => "Docker",
            Self::Podman => "Podman",
        }
    }
}

/// A workload's database, as discovery found it this run (`UpsertWorkloadDatabaseData`).
#[derive(Debug, Clone)]
pub struct WorkloadDatabase<'a> {
    /// Its project.
    pub project_id: Uuid,
    /// `buildWorkloadDatabaseServerIdentifier`.
    pub workload_identifier: &'a str,
    /// Its engine.
    pub db_system: &'a str,
    /// What a new row is called.
    pub display_name: &'a str,
    /// What found it.
    pub discovery_source: WorkloadSource,
    /// Its Service DNS names (`buildKubernetesDatabaseAliases`); none for containers.
    pub aliases: &'a [String],
    /// The entity keys of its pods, Deployments or containers seen now.
    pub member_keys_seen_now: &'a [String],
    /// Its members running now.
    pub instance_count: i64,
    /// Its version, from its image.
    pub db_version: Option<&'a str>,
    /// Its Kubernetes cluster.
    pub kubernetes_cluster_id: Option<Uuid>,
    /// Its namespace.
    pub kubernetes_namespace: Option<&'a str>,
    /// Its workload's kind.
    pub workload_kind: &'a str,
    /// Its workload's name.
    pub workload_name: &'a str,
    /// Its Docker host.
    pub docker_host_id: Option<Uuid>,
    /// Its Podman host.
    pub podman_host_id: Option<Uuid>,
    /// Whether a row may be made for it.
    pub allow_create: bool,
    /// What the app's settings say.
    pub settings: WorkloadSettings,
}

/// What the workload path reads from the app's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkloadSettings {
    /// How long a collector may be silent and still count as reporting, in minutes
    /// (`getCollectorSilenceCutoff`: `DATABASE_SERVER_COLLECTOR_STALE_MINUTES` and the lag its
    /// heartbeat may trail its data by).
    pub collector_silence_minutes: i64,
    /// `getAutoArchiveDays` (`DATABASE_SERVER_AUTO_ARCHIVE_DAYS`).
    pub auto_archive_days: i64,
}

impl Default for WorkloadSettings {
    fn default() -> Self {
        Self {
            collector_silence_minutes: 15 + 7,
            auto_archive_days: 7,
        }
    }
}

/// A workload's row as the workload path reads it (`WORKLOAD_SELECT`).
#[derive(Debug, Clone)]
pub struct WorkloadRow {
    /// What discovery reads of every row.
    pub row: DatabaseServerRow,
    member_entity_keys: Option<Value>,
    db_version: Option<String>,
    collector_last_seen_at: Option<DateTime<Utc>>,
    instance_count: Option<i64>,
    workload_kind: Option<String>,
    kubernetes_cluster_id: Option<Uuid>,
    docker_host_id: Option<Uuid>,
    podman_host_id: Option<Uuid>,
    last_seen_at: Option<DateTime<Utc>>,
}

/// The columns [`WorkloadRow`] reads.
const WORKLOAD_COLUMNS: &str = r#"_id, "projectId", name, "dbSystem", "dbSystemSource",
    "discoverySource", "serverAddress", "serverPort", "kubernetesNamespace", "workloadName",
    "isArchived", "autoArchivedAt", "workloadIdentifier", "workloadLastSeenAt",
    "retainTelemetryDataForDays", "telemetryRetentionConfig", "memberEntityKeys", "dbVersion",
    "collectorLastSeenAt", "instanceCount", "workloadKind", "kubernetesClusterId",
    "dockerHostId", "podmanHostId", "lastSeenAt""#;

impl WorkloadRow {
    fn of(row: &sqlx::postgres::PgRow) -> Option<Self> {
        Some(Self {
            row: DatabaseServerRow {
                id: row.try_get("_id").ok()?,
                project_id: row.try_get("projectId").ok()?,
                name: row.try_get("name").ok().flatten(),
                db_system: row.try_get("dbSystem").ok().flatten(),
                db_system_source: row.try_get("dbSystemSource").ok().flatten(),
                discovery_source: row.try_get("discoverySource").ok().flatten(),
                server_address: row.try_get("serverAddress").ok().flatten(),
                server_port: row.try_get("serverPort").ok().flatten(),
                kubernetes_namespace: row.try_get("kubernetesNamespace").ok().flatten(),
                workload_name: row.try_get("workloadName").ok().flatten(),
                is_archived: row.try_get("isArchived").unwrap_or(false),
                auto_archived_at: row.try_get("autoArchivedAt").ok().flatten(),
                workload_identifier: row.try_get("workloadIdentifier").ok().flatten(),
                workload_last_seen_at: row.try_get("workloadLastSeenAt").ok().flatten(),
                retain_telemetry_data_for_days: row
                    .try_get("retainTelemetryDataForDays")
                    .ok()
                    .flatten(),
                telemetry_retention_config: row.try_get("telemetryRetentionConfig").ok().flatten(),
            },
            member_entity_keys: row.try_get("memberEntityKeys").ok().flatten(),
            db_version: row.try_get("dbVersion").ok().flatten(),
            collector_last_seen_at: row.try_get("collectorLastSeenAt").ok().flatten(),
            instance_count: row
                .try_get::<Option<i32>, _>("instanceCount")
                .ok()
                .flatten()
                .map(i64::from),
            workload_kind: row.try_get("workloadKind").ok().flatten(),
            kubernetes_cluster_id: row.try_get("kubernetesClusterId").ok().flatten(),
            docker_host_id: row.try_get("dockerHostId").ok().flatten(),
            podman_host_id: row.try_get("podmanHostId").ok().flatten(),
            last_seen_at: row.try_get("lastSeenAt").ok().flatten(),
        })
    }

    /// `isCollectorFresh`: a collector reported the engine within its silence window.
    fn is_collector_fresh(&self, now: DateTime<Utc>, silence_minutes: i64) -> bool {
        self.collector_last_seen_at
            .is_some_and(|seen| seen > now - ChronoDuration::minutes(silence_minutes))
    }

    /// `isWorkloadRowFresh`: the workload path wrote this row within [`WORKLOAD_REFRESH_MINUTES`].
    fn is_workload_row_fresh(&self, now: DateTime<Utc>) -> bool {
        let fresh_after = now - ChronoDuration::minutes(WORKLOAD_REFRESH_MINUTES);
        [self.last_seen_at, self.row.workload_last_seen_at]
            .iter()
            .all(|stamp| stamp.is_some_and(|stamp| stamp > fresh_after))
    }
}

/// One of the workload's aliases, canonical (`WorkloadAlias`).
#[derive(Debug, Clone)]
struct WorkloadAlias {
    endpoint: String,
    scope: Scope,
    parsed: DatabaseEndpoint,
}

/// A stored endpoint row, as the workload path weighs it (`StoredEndpoint`).
#[derive(Debug, Clone)]
struct StoredEndpoint {
    endpoint_id: Uuid,
    database_server_id: Uuid,
    source: String,
    last_matched_at: Option<DateTime<Utc>>,
}

/// `canonicalizeWorkloadAliases`: the worker's aliases, re-canonicalized, deduped, in order,
/// capped.
fn canonicalize_workload_aliases(aliases: &[String], db_system: &str) -> Vec<WorkloadAlias> {
    let mut result: Vec<WorkloadAlias> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for alias in aliases {
        if result.len() >= MAX_WORKLOAD_ALIASES {
            break;
        }
        let Some(parsed) = parse_endpoint(alias, db_system, None, None) else {
            continue;
        };
        let endpoint = parsed.format();
        if endpoint.is_empty() || !seen.insert(endpoint.clone()) {
            continue;
        }
        result.push(WorkloadAlias {
            endpoint,
            scope: parsed.scope(),
            parsed,
        });
    }
    result
}

/// `truncate<Short|Long>Text`: the first `length` UTF-16 units, never half a character.
fn truncated(text: &str, length: usize) -> String {
    first_units(text, length).to_string()
}

/// `cleanShortText`: trimmed and clamped to a short column; none when empty.
fn clean_short_text(text: Option<&str>) -> Option<String> {
    let text = js_trim(text?);
    (!text.is_empty()).then(|| truncated(text, SHORT_TEXT_LENGTH))
}

/// `cleanLongText`.
fn clean_long_text(text: Option<&str>) -> Option<String> {
    let text = js_trim(text?);
    (!text.is_empty()).then(|| truncated(text, LONG_TEXT_LENGTH))
}

/// `toInstanceCount`.
fn to_instance_count(value: i64) -> i64 {
    value.max(0)
}

/// `getDatabaseSystemsOfFamily`: every catalogued engine of `system`'s family, the family's own
/// engine first.
fn systems_of_family(system: &str) -> Vec<String> {
    let Some(family) = family_of(system) else {
        return Vec::new();
    };
    let mut systems = vec![family.clone()];
    for descriptor in ou_databases::catalog::DATABASE_SYSTEMS {
        if descriptor.family.unwrap_or(descriptor.system) == family
            && !systems.iter().any(|known| known == descriptor.system)
        {
            systems.push(descriptor.system.to_string());
        }
    }
    systems
}

/// `ENTITY_KEY_REGEX`: a member key is 16 hex digits.
fn normalize_entity_key(value: &str) -> Option<String> {
    let key = value.trim().to_lowercase();
    (key.len() == 16 && key.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(key)
}

/// `readMemberKeys`: a stored member-key map read leniently - the canonical `{ key: iso }` map,
/// or an array of `{ key, lastSeenAt }` entries.
fn read_member_keys(value: Option<&Value>) -> HashMap<String, i64> {
    let mut entries: HashMap<String, i64> = HashMap::new();
    let mut add = |key: Option<&str>, time: Option<&Value>| {
        let (Some(key), Some(time)) = (key.and_then(normalize_entity_key), time.and_then(js_time))
        else {
            return;
        };
        let known = entries.entry(key).or_insert(time);
        if time > *known {
            *known = time;
        }
    };
    match value {
        Some(Value::Array(items)) => {
            for item in items.iter().filter(|item| item.is_object()) {
                add(
                    item.get("key").and_then(Value::as_str),
                    item.get("lastSeenAt"),
                );
            }
        }
        Some(Value::Object(map)) => {
            for (key, time) in map {
                add(Some(key), Some(time));
            }
        }
        _ => {}
    }
    entries
}

/// `Date.parse` of a stored stamp, in epoch milliseconds.
fn js_time(value: &Value) -> Option<i64> {
    let text = value.as_str()?;
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|time| time.timestamp_millis())
}

/// `mergeDatabaseServerMemberKeys`: the keys seen this run stamped `now`, older ones kept until
/// unseen for 30 days, the set capped at 200 by recency; stamps in the future clamped to `now`.
pub fn merge_member_keys(
    existing: Option<&Value>,
    seen_now: &[String],
    now: DateTime<Utc>,
) -> Value {
    let now_time = now.timestamp_millis();
    let mut entries = read_member_keys(existing);
    for time in entries.values_mut() {
        if *time > now_time {
            *time = now_time;
        }
    }
    for raw in seen_now {
        if let Some(key) = normalize_entity_key(raw) {
            entries.insert(key, now_time);
        }
    }
    let cutoff = now_time - MEMBER_KEY_MAX_AGE_DAYS * 24 * 60 * 60 * 1000;
    let mut sorted: Vec<(String, i64)> = entries.into_iter().collect();
    // Most recent first; ties by key.
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut merged = Map::new();
    for (key, time) in sorted {
        if time < cutoff {
            continue;
        }
        if merged.len() >= MEMBER_KEY_MAX_COUNT {
            break;
        }
        let stamp = DateTime::<Utc>::from_timestamp_millis(time)
            .unwrap_or(now)
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        merged.insert(key, Value::String(stamp));
    }
    Value::Object(merged)
}

/// `hasSameMemberKeys`: the same member keys, whatever their stamps.
fn has_same_member_keys(stored: Option<&Value>, merged: &Value) -> bool {
    let keys_of = |value: Option<&Value>| -> BTreeSet<String> {
        value
            .and_then(Value::as_object)
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default()
    };
    keys_of(stored) == keys_of(Some(merged))
}

/// The columns the workload path writes, beside the member keys and the liveness stamps.
#[derive(Debug, Clone, Default, PartialEq)]
struct WorkloadColumns {
    instance_count: i64,
    workload_kind: Option<String>,
    workload_name: Option<String>,
    kubernetes_namespace: Option<String>,
    kubernetes_cluster_id: Option<Uuid>,
    docker_host_id: Option<Uuid>,
    podman_host_id: Option<Uuid>,
    db_version: Option<String>,
    db_system_source: Option<String>,
    db_system: Option<String>,
    name: Option<String>,
}

impl WorkloadColumns {
    /// `workloadColumnsChanged`: whether writing these would change the row beyond its liveness.
    fn change(&self, row: &WorkloadRow, merged_keys: &Value) -> bool {
        if !has_same_member_keys(row.member_entity_keys.as_ref(), merged_keys) {
            return true;
        }
        if row.instance_count != Some(self.instance_count) {
            return true;
        }
        let differs = |written: &Option<String>, stored: &Option<String>| {
            written
                .as_ref()
                .is_some_and(|written| Some(written) != stored.as_ref())
        };
        let differs_id = |written: Option<Uuid>, stored: Option<Uuid>| {
            written.is_some_and(|written| Some(written) != stored)
        };
        differs(&self.workload_kind, &row.workload_kind)
            || differs(&self.workload_name, &row.row.workload_name)
            || differs(&self.kubernetes_namespace, &row.row.kubernetes_namespace)
            || differs_id(self.kubernetes_cluster_id, row.kubernetes_cluster_id)
            || differs_id(self.docker_host_id, row.docker_host_id)
            || differs_id(self.podman_host_id, row.podman_host_id)
            || differs(&self.db_version, &row.db_version)
            || differs(&self.db_system_source, &row.row.db_system_source)
            || differs(&self.db_system, &row.row.db_system)
            || differs(&self.name, &row.row.name)
    }
}

/// What the takeover reads of a row that holds one of the aliases: its id, its workload, when
/// that workload was seen last, and what made the row.
type OwnerFacts = (Uuid, Option<String>, Option<DateTime<Utc>>, Option<String>);

/// Of `aliases`, those another row holds, with what holds them (`HeldAlias`).
struct HeldAlias<'a> {
    alias: &'a WorkloadAlias,
    stored: StoredEndpoint,
}

fn failed(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl DatabaseServerWrites<'_> {
    /// `upsertWorkloadDatabase`: the row of a workload's database, written as discovery saw it;
    /// none when there is none to write (a miss the caller may not create, a workload that
    /// cannot be written - logged).
    pub async fn upsert_workload_database(
        &self,
        data: &WorkloadDatabase<'_>,
        now: DateTime<Utc>,
    ) -> Option<WorkloadRow> {
        match self.try_upsert_workload(data, now).await {
            Ok(row) => row,
            Err(error) => {
                tracing::error!(
                    project_id = %data.project_id,
                    "DatabaseServerService.upsertWorkloadDatabase failed for workload {}: {error}",
                    if data.workload_identifier.is_empty() {
                        "(none)"
                    } else {
                        data.workload_identifier
                    }
                );
                None
            }
        }
    }

    async fn try_upsert_workload(
        &self,
        data: &WorkloadDatabase<'_>,
        now: DateTime<Utc>,
    ) -> Result<Option<WorkloadRow>, String> {
        let workload_identifier = truncated(js_trim(data.workload_identifier), LONG_TEXT_LENGTH);
        if workload_identifier.is_empty() {
            return Ok(None);
        }
        let Some(db_system) = clean_short_text(normalize_engine(data.db_system).as_deref()) else {
            return Ok(None);
        };
        let project_id = data.project_id;
        let aliases = canonicalize_workload_aliases(data.aliases, &db_system);
        let owners_by_endpoint = self
            .find_endpoint_owners(
                project_id,
                &aliases
                    .iter()
                    .map(|alias| alias.endpoint.clone())
                    .collect::<Vec<_>>(),
            )
            .await
            .map_err(failed)?;
        let mut row = self
            .find_by_workload_identifier(project_id, &workload_identifier)
            .await
            .map_err(failed)?;
        let mut created_here = false;
        if row.is_none() {
            row = self
                .adopt_same_workload_of_engine_family(project_id, &workload_identifier, &db_system)
                .await
                .map_err(failed)?;
        }
        if row.is_none() {
            row = self
                .adopt_endpoint_database_server(
                    project_id,
                    &workload_identifier,
                    &aliases,
                    &owners_by_endpoint,
                )
                .await
                .map_err(failed)?;
        }
        if row.is_none() {
            if !data.allow_create {
                return Ok(None);
            }
            let created = self
                .create_workload_row(data, &workload_identifier, &db_system, aliases.first(), now)
                .await?;
            row = created.0;
            created_here = created.1;
        }
        let Some(mut row) = row else {
            return Ok(None);
        };
        self.claim_workload_aliases(
            &row,
            &workload_identifier,
            data.discovery_source,
            &aliases,
            &owners_by_endpoint,
            created_here
                .then(|| aliases.first().map(|alias| alias.endpoint.clone()))
                .flatten(),
            data.settings.auto_archive_days,
            now,
        )
        .await;
        let member_keys = merge_member_keys(
            row.member_entity_keys.as_ref(),
            data.member_keys_seen_now,
            now,
        );
        let mut columns = WorkloadColumns {
            instance_count: to_instance_count(data.instance_count),
            workload_kind: clean_short_text(Some(data.workload_kind)),
            workload_name: clean_long_text(Some(data.workload_name)),
            kubernetes_namespace: clean_short_text(data.kubernetes_namespace),
            kubernetes_cluster_id: data.kubernetes_cluster_id,
            docker_host_id: data.docker_host_id,
            podman_host_id: data.podman_host_id,
            ..WorkloadColumns::default()
        };
        // The image tag is the version of last resort: while a collector reports the engine's
        // own version, that one stands.
        let db_version = clean_short_text(data.db_version);
        if db_version.is_some()
            && (!row.is_collector_fresh(now, data.settings.collector_silence_minutes)
                || row.db_version.is_none())
        {
            columns.db_version = db_version;
        }
        // The image is evidence of the engine. A row created here already has it.
        let previous_system = row.row.db_system.clone();
        let engine = if created_here {
            None
        } else {
            decide_engine(
                row.row.db_system.as_deref(),
                Evidence::of_row(
                    row.row.db_system_source.as_deref(),
                    row.row.discovery_source.as_deref(),
                ),
                &db_system,
                Evidence::Container,
            )
        };
        if let Some((system, evidence)) = &engine {
            columns.db_system_source = Some(evidence.as_str().to_string());
            let current = row.row.db_system.as_deref().and_then(normalize_engine);
            if Some(system) != current.as_ref() {
                columns.db_system = Some(system.clone());
                columns.name = rename_for(
                    &NameSource {
                        name: row.row.name.as_deref(),
                        db_system: row.row.db_system.as_deref(),
                        server_address: row.row.server_address.as_deref(),
                        server_port: row.row.server_port.map(i64::from),
                        kubernetes_namespace: row.row.kubernetes_namespace.as_deref(),
                        workload_name: row.row.workload_name.as_deref(),
                    },
                    system,
                );
            }
        }
        row.row.workload_identifier = Some(workload_identifier.clone());
        if columns.change(&row, &member_keys) || !row.is_workload_row_fresh(now) {
            self.write_workload_columns(&row, &columns, &member_keys, now)
                .await
                .map_err(failed)?;
            row.member_entity_keys = Some(member_keys);
            row.instance_count = Some(columns.instance_count);
            row.last_seen_at = Some(now);
            row.row.workload_last_seen_at = Some(now);
            if engine.is_some() {
                row.row.db_system_source = columns.db_system_source.clone();
                if columns.db_system.is_some() {
                    row.row.db_system = columns.db_system.clone();
                }
                if columns.name.is_some() {
                    row.row.name = columns.name.clone();
                }
            }
            if columns.db_version.is_some() {
                row.db_version = columns.db_version.clone();
            }
        }
        if let (Some((_, evidence)), Some(previous), Some(now_system)) =
            (&engine, &previous_system, &row.row.db_system)
        {
            if now_system != previous {
                self.write_engine_corrected_feed(&row.row, now_system, previous, *evidence)
                    .await;
            }
        }
        self.restore_if_auto_archived(&row.row).await;
        Ok(Some(row))
    }

    /// `updateColumnsByIdWithoutHooks` of the workload path's columns.
    async fn write_workload_columns(
        &self,
        row: &WorkloadRow,
        columns: &WorkloadColumns,
        member_keys: &Value,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "DatabaseServer"
               SET "memberEntityKeys" = $2, "instanceCount" = $3, "lastSeenAt" = $4,
                   "workloadLastSeenAt" = $4,
                   "workloadKind" = COALESCE($5, "workloadKind"),
                   "workloadName" = COALESCE($6, "workloadName"),
                   "kubernetesNamespace" = COALESCE($7, "kubernetesNamespace"),
                   "kubernetesClusterId" = COALESCE($8, "kubernetesClusterId"),
                   "dockerHostId" = COALESCE($9, "dockerHostId"),
                   "podmanHostId" = COALESCE($10, "podmanHostId"),
                   "dbVersion" = COALESCE($11, "dbVersion"),
                   "dbSystemSource" = COALESCE($12, "dbSystemSource"),
                   "dbSystem" = COALESCE($13, "dbSystem"),
                   name = COALESCE($14, name),
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE _id = $1"#,
        )
        .bind(row.row.id)
        .bind(member_keys)
        .bind(i32::try_from(columns.instance_count).unwrap_or(i32::MAX))
        .bind(now)
        .bind(columns.workload_kind.as_deref())
        .bind(columns.workload_name.as_deref())
        .bind(columns.kubernetes_namespace.as_deref())
        .bind(columns.kubernetes_cluster_id)
        .bind(columns.docker_host_id)
        .bind(columns.podman_host_id)
        .bind(columns.db_version.as_deref())
        .bind(columns.db_system_source.as_deref())
        .bind(columns.db_system.as_deref())
        .bind(columns.name.as_deref())
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// `findByWorkloadIdentifier`.
    async fn find_by_workload_identifier(
        &self,
        project_id: Uuid,
        workload_identifier: &str,
    ) -> Result<Option<WorkloadRow>, sqlx::Error> {
        let sql = format!(
            r#"SELECT {WORKLOAD_COLUMNS} FROM "DatabaseServer"
               WHERE "projectId" = $1 AND "workloadIdentifier" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(workload_identifier)
            .fetch_optional(self.pool)
            .await?;
        Ok(row.as_ref().and_then(WorkloadRow::of))
    }

    /// `findEndpointOwners`: each endpoint that has a stored row, and that row.
    async fn find_endpoint_owners(
        &self,
        project_id: Uuid,
        endpoints: &[String],
    ) -> Result<HashMap<String, StoredEndpoint>, sqlx::Error> {
        let mut owners = HashMap::new();
        if endpoints.is_empty() {
            return Ok(owners);
        }
        let rows = sqlx::query(
            r#"SELECT _id, endpoint, "databaseServerId", source, "lastMatchedAt"
               FROM "DatabaseServerEndpoint"
               WHERE "projectId" = $1 AND endpoint = ANY($2::text[]) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(endpoints)
        .fetch_all(self.pool)
        .await?;
        for row in rows {
            let endpoint: Option<String> = row.try_get("endpoint").ok().flatten();
            let database_server_id: Option<Uuid> = row.try_get("databaseServerId").ok().flatten();
            let (Some(endpoint), Some(database_server_id)) = (endpoint, database_server_id) else {
                continue;
            };
            owners.insert(
                endpoint,
                StoredEndpoint {
                    endpoint_id: row.try_get("_id")?,
                    database_server_id,
                    source: row
                        .try_get::<Option<String>, _>("source")
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "auto".to_string()),
                    last_matched_at: row.try_get("lastMatchedAt").ok().flatten(),
                },
            );
        }
        Ok(owners)
    }

    /// `adoptSameWorkloadOfEngineFamily`: the row of the SAME workload stored under another
    /// identifier of its engine family (the old engine-keyed identifiers), re-keyed to this one.
    /// Two candidates is ambiguous and adopts neither.
    async fn adopt_same_workload_of_engine_family(
        &self,
        project_id: Uuid,
        workload_identifier: &str,
        db_system: &str,
    ) -> Result<Option<WorkloadRow>, sqlx::Error> {
        let Some(separator) = workload_identifier.find('|').filter(|at| *at > 0) else {
            return Ok(None);
        };
        let workload = &workload_identifier[separator + 1..];
        let candidates: Vec<String> = systems_of_family(db_system)
            .iter()
            .map(|system| {
                truncated(
                    &format!("{system}|{workload}").to_lowercase(),
                    LONG_TEXT_LENGTH,
                )
            })
            .filter(|candidate| candidate != workload_identifier)
            .collect();
        if candidates.is_empty() {
            return Ok(None);
        }
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT _id, "workloadIdentifier" FROM "DatabaseServer"
               WHERE "projectId" = $1 AND "workloadIdentifier" = ANY($2::text[])
                 AND "deletedAt" IS NULL
               LIMIT 2"#,
        )
        .bind(project_id)
        .bind(&candidates)
        .fetch_all(self.pool)
        .await?;
        let [(previous_id, Some(previous_workload))] = rows.as_slice() else {
            return Ok(None);
        };
        let rekeyed = sqlx::query(
            r#"UPDATE "DatabaseServer"
               SET "workloadIdentifier" = $1, "updatedAt" = CURRENT_TIMESTAMP
               WHERE _id = $2 AND "workloadIdentifier" IS NOT DISTINCT FROM $3"#,
        )
        .bind(workload_identifier)
        .bind(previous_id)
        .bind(previous_workload)
        .execute(self.pool)
        .await;
        match rekeyed {
            Ok(done) if done.rows_affected() > 0 => tracing::info!(
                %project_id,
                "DatabaseServerService: workload {previous_workload} is now {workload_identifier} - the same workload under an engine of the same family; database {previous_id} kept."
            ),
            Ok(_) => {}
            Err(error) => tracing::debug!(
                "DatabaseServerService: re-keying database {previous_id} to workload {workload_identifier} failed: {error}"
            ),
        }
        // Whatever happened, the workload index now holds the truth.
        self.find_by_workload_identifier(project_id, workload_identifier)
            .await
    }

    /// `adoptEndpointDatabaseServer`: the row application traces made for the workload's global
    /// aliases, when exactly one row owns them and it is no other workload's.
    async fn adopt_endpoint_database_server(
        &self,
        project_id: Uuid,
        workload_identifier: &str,
        aliases: &[WorkloadAlias],
        owners: &HashMap<String, StoredEndpoint>,
    ) -> Result<Option<WorkloadRow>, sqlx::Error> {
        // Only GLOBAL-scope aliases vote.
        let owner_ids: BTreeSet<Uuid> = aliases
            .iter()
            .filter(|alias| alias.scope == Scope::Global)
            .filter_map(|alias| owners.get(&alias.endpoint))
            .map(|stored| stored.database_server_id)
            .collect();
        let owner_id = match owner_ids.len() {
            0 => return Ok(None),
            1 => owner_ids.into_iter().next(),
            count => {
                tracing::info!(
                    %project_id,
                    "DatabaseServerService: not adopting an existing database for workload {workload_identifier} - its endpoints belong to {count} different databases."
                );
                return Ok(None);
            }
        };
        let Some(owner_id) = owner_id else {
            return Ok(None);
        };
        let Some(candidate) = self.find_row(project_id, owner_id).await? else {
            return Ok(None);
        };
        if let Some(other) = &candidate.workload_identifier {
            // Already another workload's database: two workloads, two rows.
            tracing::debug!(
                %project_id,
                "DatabaseServerService: not adopting database {owner_id} for workload {workload_identifier} - it already belongs to workload {other}."
            );
            return Ok(None);
        }
        // A compare-and-set on the empty workloadIdentifier: two workloads racing to adopt the
        // same row cannot both win.
        if let Err(error) = sqlx::query(
            r#"UPDATE "DatabaseServer"
               SET "workloadIdentifier" = $1, "updatedAt" = CURRENT_TIMESTAMP
               WHERE _id = $2 AND "workloadIdentifier" IS NULL"#,
        )
        .bind(workload_identifier)
        .bind(candidate.id)
        .execute(self.pool)
        .await
        {
            tracing::debug!(
                "DatabaseServerService: adopting database {owner_id} for workload {workload_identifier} failed: {error}"
            );
        }
        self.find_by_workload_identifier(project_id, workload_identifier)
            .await
    }

    /// `createWorkloadDatabaseServer`: the workload's row, named as discovery shows it, its
    /// identity its workload, seen now; a racing run's row is found instead. Whether it was made
    /// here comes with it.
    async fn create_workload_row(
        &self,
        data: &WorkloadDatabase<'_>,
        workload_identifier: &str,
        db_system: &str,
        primary_alias: Option<&WorkloadAlias>,
        now: DateTime<Utc>,
    ) -> Result<(Option<WorkloadRow>, bool), String> {
        let name = {
            let given = js_trim(data.display_name);
            let name = if given.is_empty() {
                server_display_name(
                    db_system,
                    Named::Workload {
                        name: data.workload_name,
                        namespace: data.kubernetes_namespace,
                    },
                )
            } else {
                given.to_string()
            };
            truncated(&name, SHORT_TEXT_LENGTH)
        };
        let member_keys = merge_member_keys(None, data.member_keys_seen_now, now);
        let id = Uuid::new_v4();
        let mut transaction = self.pool.begin().await.map_err(failed)?;
        let inserted = sqlx::query(
            r#"INSERT INTO "DatabaseServer"
                   (_id, "createdAt", "updatedAt", version, "projectId", name, slug,
                    "databaseIdentifier", "workloadIdentifier", "dbSystem", "discoverySource",
                    "instanceCount", "lastSeenAt", "workloadLastSeenAt", "memberEntityKeys",
                    "workloadKind", "workloadName", "kubernetesNamespace", "kubernetesClusterId",
                    "dockerHostId", "podmanHostId", "dbVersion", "serverAddress", "serverPort",
                    "isArchived", "createdByActorType")
               VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $6, $7, $8, $9, $2, $2, $10, $11, $12, $13,
                       $14, $15, $16, $17, $18, $19, false, 'System')
               ON CONFLICT DO NOTHING"#,
        )
        .bind(id)
        .bind(now)
        .bind(data.project_id)
        .bind(&name)
        .bind(Slug::get_slug(&name, Some(SHORT_TEXT_LENGTH)))
        .bind(workload_identifier)
        .bind(db_system)
        .bind(data.discovery_source.as_str())
        .bind(i32::try_from(to_instance_count(data.instance_count)).unwrap_or(i32::MAX))
        .bind(&member_keys)
        .bind(clean_short_text(Some(data.workload_kind)))
        .bind(clean_long_text(Some(data.workload_name)))
        .bind(clean_short_text(data.kubernetes_namespace))
        .bind(data.kubernetes_cluster_id)
        .bind(data.docker_host_id)
        .bind(data.podman_host_id)
        .bind(clean_short_text(data.db_version))
        .bind(primary_alias.map(|alias| truncated(&alias.parsed.host, LONG_TEXT_LENGTH)))
        .bind(
            primary_alias
                .and_then(|alias| alias.parsed.port)
                .map(i32::from),
        )
        .execute(&mut *transaction)
        .await
        .map_err(failed)?;
        if inserted.rows_affected() > 0 {
            queue_rules_of_discovered_resource(
                &mut transaction,
                "DatabaseServer",
                &data.project_id.to_string(),
                &id.to_string(),
            )
            .await
            .map_err(failed)?;
        }
        transaction.commit().await.map_err(failed)?;
        if inserted.rows_affected() == 0 {
            // A racing run created this workload's row first.
            let existing = self
                .find_by_workload_identifier(data.project_id, workload_identifier)
                .await
                .map_err(failed)?;
            return match existing {
                Some(existing) => Ok((Some(existing), false)),
                None => Err(format!(
                    "could not create the database of workload {workload_identifier}"
                )),
            };
        }
        let row = self
            .find_by_workload_identifier(data.project_id, workload_identifier)
            .await
            .map_err(failed)?;
        if let Some(row) = &row {
            self.write_workload_created_feed(row, data).await;
            // And its project's label and owner rules, as Node's create gave them.
            apply_rules_to_discovered_resource(
                self.pool,
                "DatabaseServer",
                &data.project_id.to_string(),
                &row.row.id.to_string(),
            )
            .await;
        }
        Ok((row, true))
    }

    /// The name of a database's cluster or host, for its feed; none when unreadable
    /// (`readParentName`).
    async fn parent_name(&self, table: &str, id: Option<Uuid>) -> Option<String> {
        let id = id?;
        let sql = format!(r#"SELECT name FROM "{table}" WHERE _id = $1 AND "deletedAt" IS NULL"#);
        match sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(self.pool)
            .await
        {
            Ok(name) => clean_short_text(name.flatten().as_deref()),
            Err(error) => {
                tracing::warn!(
                    "DatabaseServerService: could not read the name of {table} {id}: {error}"
                );
                None
            }
        }
    }

    /// `writeDatabaseServerCreatedFeed` of a workload's row (`describeCreationOrigin`): which
    /// discovery path found it, and where.
    async fn write_workload_created_feed(&self, row: &WorkloadRow, data: &WorkloadDatabase<'_>) {
        let link = self.database_link(row.row.project_id, row.row.id).await;
        let (summary, explanation) = match data.discovery_source {
            WorkloadSource::Kubernetes => {
                let cluster = self
                    .parent_name("KubernetesCluster", row.kubernetes_cluster_id)
                    .await;
                let workload = describe_kubernetes_workload(row);
                (
                    format!(
                        "was created automatically: detected from {workload}{}",
                        cluster
                            .map(|cluster| format!(" on Kubernetes cluster {cluster}"))
                            .unwrap_or_default()
                    ),
                    "The Kubernetes agent reports the pods of the cluster. OneUptime found a database engine running in this workload's pods and registered the workload as one database; the Kubernetes Services in front of it became its endpoints.".to_string(),
                )
            }
            source @ (WorkloadSource::Docker | WorkloadSource::Podman) => {
                let is_docker = source == WorkloadSource::Docker;
                let platform = if is_docker { "Docker" } else { "Podman" };
                let host = if is_docker {
                    self.parent_name("DockerHost", row.docker_host_id).await
                } else {
                    self.parent_name("PodmanHost", row.podman_host_id).await
                };
                let workload = describe_container_workload(row);
                let explanation = match container_service_kind(row) {
                    Some(service) => format!(
                        "The {platform} agent reports the containers of the host. OneUptime found a database engine running in the containers of this {service} and registered the service as one database, its containers as members."
                    ),
                    None => format!(
                        "The {platform} agent reports the containers of the host. OneUptime found a database engine running in this container and registered it as a database."
                    ),
                };
                (
                    format!(
                        "was created automatically: detected from {workload}{}",
                        match host {
                            Some(host) => format!(" on {platform} host {host}"),
                            None => format!(" on a {platform} host"),
                        }
                    ),
                    explanation,
                )
            }
        };
        let info = FeedMarkdown::template(
            &["🤖 ", " ", "."],
            &[MarkdownArg::Markdown(&link), MarkdownArg::Text(&summary)],
        );
        let created_by = FeedMarkdown::as_markdown(
            "**Created by**: No user. OneUptime created this database on its own.",
        );
        let how = FeedMarkdown::template(
            &["**How it was created**: ", ""],
            &[MarkdownArg::Text(&explanation)],
        );
        let discovered_from = FeedMarkdown::template(
            &["**Discovered from**: ", ""],
            &[MarkdownArg::Text(data.discovery_source.label())],
        );
        let identifier = row.row.workload_identifier.clone().unwrap_or_default();
        let identifier_line = FeedMarkdown::template(
            &["**Database identifier**: `", "`"],
            &[MarkdownArg::Text(&identifier)],
        );
        let mut parts = vec![
            MarkdownArg::Markdown(&created_by),
            MarkdownArg::Markdown(&how),
            MarkdownArg::Markdown(&discovered_from),
        ];
        if !identifier.is_empty() {
            parts.push(MarkdownArg::Markdown(&identifier_line));
        }
        let more = FeedMarkdown::join(&parts, "\n\n");
        create_feed_item(
            self.service,
            DATABASE_SERVER_FEED,
            FeedItem {
                record_id: row.row.id.to_string(),
                project_id: row.row.project_id.to_string(),
                event_type: "DatabaseServerCreated".to_string(),
                feed_info_in_markdown: info.into_string(),
                more_information_in_markdown: Some(more.into_string()),
                display_color: Some(GREEN_500.to_string()),
                ..FeedItem::default()
            },
        )
        .await;
    }

    /// `claimEndpoint` with a source: makes an endpoint the database's, never taking it from
    /// another.
    async fn claim_endpoint_as(
        &self,
        project_id: Uuid,
        database_server_id: Uuid,
        endpoint: &str,
        is_primary: bool,
        source: &str,
        now: DateTime<Utc>,
    ) -> Result<Claim, sqlx::Error> {
        let classify = |owner: Uuid| {
            if owner == database_server_id {
                Claim::AlreadyOwnedByThis
            } else {
                Claim::OwnedByOther
            }
        };
        if let Some(owner) = self.find_owner(project_id, endpoint).await? {
            let claim = classify(owner.database_server_id);
            if claim == Claim::AlreadyOwnedByThis {
                self.mark_endpoint_matched(&owner, now).await;
            }
            return Ok(claim);
        }
        let inserted = sqlx::query(
            r#"INSERT INTO "DatabaseServerEndpoint"
                   (_id, "createdAt", "updatedAt", version, "projectId", "databaseServerId",
                    endpoint, "isPrimary", source, "lastMatchedAt", "createdByActorType")
               VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $7, $2, 'System')
               ON CONFLICT ("projectId", endpoint) DO NOTHING"#,
        )
        .bind(Uuid::new_v4())
        .bind(now)
        .bind(project_id)
        .bind(database_server_id)
        .bind(endpoint)
        .bind(is_primary)
        .bind(source)
        .execute(self.pool)
        .await?;
        if inserted.rows_affected() > 0 {
            return Ok(Claim::Claimed);
        }
        Ok(self
            .find_owner(project_id, endpoint)
            .await?
            .map_or(Claim::OwnedByOther, |owner| {
                classify(owner.database_server_id)
            }))
    }

    /// `claimWorkloadAliases`: claims the unowned aliases; takes over those a gone workload or an
    /// untouched duplicate application traces made holds; re-stamps the ones already its own
    /// (at most hourly); and, for a Kubernetes workload, releases its "workload" aliases it no
    /// longer produces. Each step is best-effort: one failing never stops the next.
    #[allow(clippy::too_many_arguments)]
    async fn claim_workload_aliases(
        &self,
        row: &WorkloadRow,
        workload_identifier: &str,
        source: WorkloadSource,
        aliases: &[WorkloadAlias],
        owners: &HashMap<String, StoredEndpoint>,
        primary_endpoint: Option<String>,
        auto_archive_days: i64,
        now: DateTime<Utc>,
    ) {
        let (project_id, own_id) = (row.row.project_id, row.row.id);
        let refresh_before = now - ChronoDuration::seconds(ENDPOINT_MATCH_REFRESH_SECONDS);
        let mut held_by_others: Vec<HeldAlias<'_>> = Vec::new();
        let mut raced_by_others: Vec<String> = Vec::new();
        let mut owned_to_refresh: Vec<String> = Vec::new();
        let mut primary_claimed = false;
        for alias in aliases {
            match owners.get(&alias.endpoint) {
                Some(stored) if stored.database_server_id == own_id => {
                    if stored
                        .last_matched_at
                        .is_none_or(|matched| matched < refresh_before)
                    {
                        owned_to_refresh.push(alias.endpoint.clone());
                    }
                }
                Some(stored) => held_by_others.push(HeldAlias {
                    alias,
                    stored: stored.clone(),
                }),
                None => {
                    let is_primary = primary_endpoint.as_deref() == Some(alias.endpoint.as_str());
                    match self
                        .claim_endpoint_as(
                            project_id,
                            own_id,
                            &alias.endpoint,
                            is_primary,
                            "workload",
                            now,
                        )
                        .await
                    {
                        Ok(Claim::OwnedByOther) => raced_by_others.push(alias.endpoint.clone()),
                        Ok(Claim::Claimed) if is_primary => primary_claimed = true,
                        Ok(_) => {}
                        Err(error) => tracing::warn!(
                            %project_id,
                            "DatabaseServerService: claiming endpoint {} for workload {workload_identifier} failed: {error}",
                            alias.endpoint
                        ),
                    }
                }
            }
        }
        // A row created in this run whose first alias could not be claimed has no primary
        // endpoint yet; any other row is asked (lazily).
        let needs_primary = primary_endpoint.as_ref().map(|_| !primary_claimed);
        let not_taken = match self
            .take_over_workload_aliases(
                row,
                workload_identifier,
                &held_by_others,
                needs_primary,
                auto_archive_days,
                now,
            )
            .await
        {
            Ok(not_taken) => not_taken,
            Err(error) => {
                tracing::warn!(
                    %project_id,
                    "DatabaseServerService: taking over endpoints for workload {workload_identifier} failed: {error}"
                );
                held_by_others
                    .iter()
                    .map(|held| held.alias.endpoint.clone())
                    .collect()
            }
        };
        if !owned_to_refresh.is_empty() {
            if let Err(error) = sqlx::query(
                r#"UPDATE "DatabaseServerEndpoint" SET "lastMatchedAt" = $1
                   WHERE "projectId" = $2 AND "databaseServerId" = $3
                     AND endpoint = ANY($4::text[])
                     AND ("lastMatchedAt" IS NULL OR "lastMatchedAt" < $5)
                     AND "deletedAt" IS NULL"#,
            )
            .bind(now)
            .bind(project_id)
            .bind(own_id)
            .bind(&owned_to_refresh)
            .bind(refresh_before)
            .execute(self.pool)
            .await
            {
                tracing::warn!(
                    %project_id,
                    "DatabaseServerService: refreshing endpoints of workload {workload_identifier} failed: {error}"
                );
            }
        }
        // Only Kubernetes workloads produce aliases, so only they can drop one.
        if source == WorkloadSource::Kubernetes {
            let keep: Vec<String> = aliases.iter().map(|alias| alias.endpoint.clone()).collect();
            let released: Result<Vec<String>, sqlx::Error> = sqlx::query_scalar(
                r#"WITH released AS (
                       DELETE FROM "DatabaseServerEndpoint"
                       WHERE "projectId" = $1 AND "databaseServerId" = $2 AND source = 'workload'
                         AND "isPrimary" = false AND NOT (endpoint = ANY($3::text[]))
                         AND ("lastMatchedAt" IS NULL OR "lastMatchedAt" < $4)
                       RETURNING endpoint
                   )
                   SELECT endpoint FROM released"#,
            )
            .bind(project_id)
            .bind(own_id)
            .bind(&keep)
            .bind(now - ChronoDuration::minutes(WORKLOAD_ALIAS_RELEASE_MINUTES))
            .fetch_all(self.pool)
            .await;
            match released {
                Ok(released) if !released.is_empty() => tracing::info!(
                    %project_id,
                    "DatabaseServerService: released {} endpoint(s) workload {workload_identifier} no longer serves: {}",
                    released.len(),
                    released.join(", ")
                ),
                Ok(_) => {}
                Err(error) => tracing::warn!(
                    %project_id,
                    "DatabaseServerService: releasing endpoints of workload {workload_identifier} failed: {error}"
                ),
            }
        }
        let owned_by_others: Vec<String> = not_taken.into_iter().chain(raced_by_others).collect();
        if !owned_by_others.is_empty() {
            tracing::debug!(
                %project_id,
                "DatabaseServerService: skipped {} endpoint(s) of workload {workload_identifier} that belong to other databases: {}",
                owned_by_others.len(),
                owned_by_others.join(", ")
            );
        }
    }

    /// `takeOverWorkloadAliases`: of the aliases other rows hold, the ones whose row is a gone
    /// workload or an untouched duplicate application traces made move to this one - never a
    /// person's endpoint. The aliases left with their owners.
    async fn take_over_workload_aliases(
        &self,
        row: &WorkloadRow,
        workload_identifier: &str,
        held_by_others: &[HeldAlias<'_>],
        mut needs_primary: Option<bool>,
        auto_archive_days: i64,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, sqlx::Error> {
        let project_id = row.row.project_id;
        let mut not_taken: Vec<String> = Vec::new();
        let mut candidates: Vec<&HeldAlias<'_>> = Vec::new();
        for held in held_by_others {
            if held.stored.source == "user" {
                not_taken.push(held.alias.endpoint.clone());
            } else {
                candidates.push(held);
            }
        }
        if candidates.is_empty() {
            return Ok(not_taken);
        }
        let owner_ids: Vec<Uuid> = candidates
            .iter()
            .map(|held| held.stored.database_server_id)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let owners: Vec<OwnerFacts> = sqlx::query_as(
            r#"SELECT _id, "workloadIdentifier", "workloadLastSeenAt", "discoverySource"
                   FROM "DatabaseServer"
                   WHERE "projectId" = $1 AND _id = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&owner_ids)
        .fetch_all(self.pool)
        .await?;
        let owners_by_id: BTreeMap<Uuid, (Option<String>, Option<DateTime<Utc>>)> = owners
            .iter()
            .map(|(id, workload, seen, _)| (*id, (workload.clone(), *seen)))
            .collect();
        let trace_rows: Vec<Uuid> = owners
            .iter()
            .filter(|(_, workload, _, source)| {
                workload.is_none() && source.as_deref() == Some("client-spans")
            })
            .map(|(id, ..)| *id)
            .collect();
        let duplicates = self
            .find_untouched_trace_rows(project_id, now, auto_archive_days, &trace_rows)
            .await?;
        for held in candidates {
            let owner = owners_by_id.get(&held.stored.database_server_id);
            let gone_workload = owner.is_some_and(|(workload, seen)| {
                workload
                    .as_deref()
                    .is_some_and(|workload| workload != workload_identifier)
                    && seen.is_none_or(|seen| {
                        seen < now - ChronoDuration::minutes(WORKLOAD_GONE_MINUTES)
                    })
            });
            let trace_duplicate = duplicates.contains(&held.stored.database_server_id);
            if !gone_workload && !trace_duplicate {
                not_taken.push(held.alias.endpoint.clone());
                continue;
            }
            let is_primary = match needs_primary {
                Some(needs) => needs,
                None => {
                    let has_primary: bool = sqlx::query_scalar(
                        r#"SELECT EXISTS (SELECT 1 FROM "DatabaseServerEndpoint"
                           WHERE "projectId" = $1 AND "databaseServerId" = $2
                             AND "isPrimary" = true AND "deletedAt" IS NULL)"#,
                    )
                    .bind(project_id)
                    .bind(row.row.id)
                    .fetch_one(self.pool)
                    .await?;
                    !has_primary
                }
            };
            let moved: Option<Uuid> = sqlx::query_scalar(
                r#"WITH moved AS (
                       UPDATE "DatabaseServerEndpoint"
                       SET "databaseServerId" = $1, source = 'workload', "isPrimary" = $2,
                           "lastMatchedAt" = $3, "updatedAt" = CURRENT_TIMESTAMP
                       WHERE _id = $4 AND "projectId" = $5 AND "databaseServerId" = $6
                         AND COALESCE(source, '') <> 'user' AND "deletedAt" IS NULL
                       RETURNING _id
                   )
                   SELECT _id FROM moved"#,
            )
            .bind(row.row.id)
            .bind(is_primary)
            .bind(now)
            .bind(held.stored.endpoint_id)
            .bind(project_id)
            .bind(held.stored.database_server_id)
            .fetch_optional(self.pool)
            .await?;
            if moved.is_none() {
                not_taken.push(held.alias.endpoint.clone());
                needs_primary = Some(is_primary);
                continue;
            }
            needs_primary = Some(false);
            tracing::info!(
                %project_id,
                "DatabaseServerService: moved endpoint {} from database {} ({}) to workload {workload_identifier}.",
                held.alias.endpoint,
                held.stored.database_server_id,
                if gone_workload {
                    "its workload is gone"
                } else {
                    "an untouched duplicate application traces created"
                }
            );
        }
        Ok(not_taken)
    }

    /// `findUntouchedTraceRows`: of `ids`, the trace-discovered rows nobody invested in.
    async fn find_untouched_trace_rows(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
        auto_archive_days: i64,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, sqlx::Error> {
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let grace_days = MANUAL_RESTORE_GRACE_DAYS.max(auto_archive_days);
        let sql = format!(
            r#"SELECT ds."_id", ds."name", ds."dbSystem", ds."serverAddress", ds."serverPort"
               FROM "DatabaseServer" ds
               WHERE ds."projectId" = $1 AND ds."_id" = ANY($2::uuid[])
                 AND ds."deletedAt" IS NULL AND ds."workloadIdentifier" IS NULL
                 AND ds."discoverySource" = 'client-spans'
                 AND (ds."manuallyRestoredAt" IS NULL OR ds."manuallyRestoredAt" < $3)
                 AND COALESCE(BTRIM(ds."description"), '') = ''
                 AND {UNTOUCHED_DATABASE_SERVER_PREDICATE}"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(ids)
            .bind(now - ChronoDuration::days(grace_days))
            .fetch_all(self.pool)
            .await?;
        let mut found = HashSet::new();
        for row in rows {
            let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let name: Option<String> = row.try_get("name").ok().flatten();
            let db_system: Option<String> = row.try_get("dbSystem").ok().flatten();
            let server_address: Option<String> = row.try_get("serverAddress").ok().flatten();
            let server_port: Option<i32> = row.try_get("serverPort").ok().flatten();
            if has_generated_name(&NameSource {
                name: name.as_deref(),
                db_system: db_system.as_deref(),
                server_address: server_address.as_deref(),
                server_port: server_port.map(i64::from),
                kubernetes_namespace: None,
                workload_name: None,
            }) {
                found.insert(id);
            }
        }
        Ok(found)
    }
}

/// `describeKubernetesWorkload`: "the pods of StatefulSet data/postgres", "pod data/pg-debug".
fn describe_kubernetes_workload(row: &WorkloadRow) -> String {
    let name: Vec<String> = [
        clean_short_text(row.row.kubernetes_namespace.as_deref()),
        clean_long_text(row.row.workload_name.as_deref()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let name = name.join("/");
    let kind = clean_short_text(row.workload_kind.as_deref());
    if name.is_empty() {
        return "a Kubernetes workload's pods".to_string();
    }
    if kind.as_deref() == Some("Pod") {
        return format!("pod {name}");
    }
    match kind {
        Some(kind) => format!("the pods of {kind} {name}"),
        None => format!("the pods of {name}"),
    }
}

/// `containerServiceKind`.
fn container_service_kind(row: &WorkloadRow) -> Option<String> {
    clean_short_text(row.workload_kind.as_deref())
        .filter(|kind| kind == "Compose service" || kind == "Swarm service")
}

/// `describeContainerWorkload`: "container e2e-receivers-mariadb", "Compose service shop-postgres".
fn describe_container_workload(row: &WorkloadRow) -> String {
    let name = clean_long_text(row.row.workload_name.as_deref());
    match (container_service_kind(row), name) {
        (Some(service), Some(name)) => format!("{service} {name}"),
        (Some(service), None) => format!("a {service}"),
        (None, Some(name)) => format!("container {name}"),
        (None, None) => "a container".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_databases::endpoint::parse_endpoint;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_model_hooks::resource_rules::testing::seed;
    use ou_model_hooks::DashboardUrl;
    use serde_json::json;
    use std::sync::Arc;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|time| time.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn member_keys_are_merged_aged_and_capped_by_recency() {
        let now = at("2026-12-19T10:00:00Z");
        let existing = json!({
            "aaaaaaaaaaaaaaaa": "2026-12-18T10:00:00.000Z",
            "BBBBBBBBBBBBBBBB": "2026-10-01T10:00:00.000Z",
            "cccccccccccccccc": "2027-01-01T00:00:00.000Z",
            "not-a-key": "2026-12-18T10:00:00.000Z",
        });
        let merged = merge_member_keys(
            Some(&existing),
            &[
                "dddddddddddddddd".to_string(),
                " AAAAAAAAAAAAAAAA ".to_string(),
            ],
            now,
        );
        assert_eq!(
            merged,
            json!({
                "aaaaaaaaaaaaaaaa": "2026-12-19T10:00:00.000Z",
                "cccccccccccccccc": "2026-12-19T10:00:00.000Z",
                "dddddddddddddddd": "2026-12-19T10:00:00.000Z",
            })
        );
        let listed =
            json!([{ "key": "eeeeeeeeeeeeeeee", "lastSeenAt": "2026-12-19T09:00:00Z" }, "x"]);
        assert_eq!(
            merge_member_keys(Some(&listed), &[], now),
            json!({ "eeeeeeeeeeeeeeee": "2026-12-19T09:00:00.000Z" })
        );
        let many: Vec<String> = (0..250).map(|n| format!("{n:016x}")).collect();
        assert_eq!(
            merge_member_keys(None, &many, now)
                .as_object()
                .map(Map::len),
            Some(200)
        );
    }

    #[test]
    fn a_family_lists_its_own_engine_first() {
        let systems = systems_of_family("valkey");
        assert_eq!(systems.first().map(String::as_str), Some("redis"));
        assert!(systems.iter().any(|system| system == "valkey"));
        assert!(systems.iter().any(|system| system == "keydb"));
        assert!(systems_of_family("").is_empty());

        let base_row = WorkloadRow {
            row: DatabaseServerRow {
                id: Uuid::nil(),
                project_id: Uuid::nil(),
                name: None,
                db_system: None,
                db_system_source: None,
                discovery_source: None,
                server_address: None,
                server_port: None,
                kubernetes_namespace: Some("data".to_string()),
                workload_name: Some("pg".to_string()),
                is_archived: false,
                auto_archived_at: None,
                workload_identifier: None,
                workload_last_seen_at: None,
                retain_telemetry_data_for_days: None,
                telemetry_retention_config: None,
            },
            member_entity_keys: None,
            db_version: None,
            collector_last_seen_at: None,
            instance_count: None,
            workload_kind: Some("StatefulSet".to_string()),
            kubernetes_cluster_id: None,
            docker_host_id: None,
            podman_host_id: None,
            last_seen_at: None,
        };
        assert_eq!(
            describe_kubernetes_workload(&base_row),
            "the pods of StatefulSet data/pg"
        );
        assert_eq!(
            describe_kubernetes_workload(&WorkloadRow {
                workload_kind: Some("Pod".to_string()),
                ..base_row.clone()
            }),
            "pod data/pg"
        );
        assert_eq!(
            describe_kubernetes_workload(&WorkloadRow {
                workload_kind: None,
                ..base_row.clone()
            }),
            "the pods of data/pg"
        );
        assert_eq!(
            describe_kubernetes_workload(&WorkloadRow {
                row: DatabaseServerRow {
                    kubernetes_namespace: None,
                    workload_name: None,
                    ..base_row.row.clone()
                },
                ..base_row.clone()
            }),
            "a Kubernetes workload's pods"
        );
        assert_eq!(
            describe_container_workload(&WorkloadRow {
                workload_kind: Some("Compose service".to_string()),
                ..base_row.clone()
            }),
            "Compose service pg"
        );
        assert_eq!(
            describe_container_workload(&WorkloadRow {
                workload_kind: Some("Swarm service".to_string()),
                row: DatabaseServerRow {
                    workload_name: None,
                    ..base_row.row.clone()
                },
                ..base_row.clone()
            }),
            "a Swarm service"
        );
        assert_eq!(describe_container_workload(&base_row), "container pg");
        assert_eq!(
            describe_container_workload(&WorkloadRow {
                row: DatabaseServerRow {
                    workload_name: None,
                    ..base_row.row.clone()
                },
                ..base_row
            }),
            "a container"
        );
    }

    #[tokio::test]
    async fn upsert_workload_database_creates_updates_takes_over_and_releases_aliases_on_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        seed(
            &pool,
            &project_id.to_string(),
            "Project",
            json!({ "_id": project_id, "name": "Workloads", "slug": "workloads" }),
        )
        .await?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let dashboard = DashboardUrl::default();
        let writes = DatabaseServerWrites {
            pool: &pool,
            service: &service,
            dashboard: &dashboard,
        };
        let now = Utc::now();

        // Empty identifier / invalid engine / allow_create = false all return None.
        let mut req = WorkloadDatabase {
            project_id,
            workload_identifier: "",
            db_system: "postgresql",
            display_name: "pg-main",
            discovery_source: WorkloadSource::Kubernetes,
            aliases: &[],
            member_keys_seen_now: &[],
            instance_count: 1,
            db_version: Some("16.2"),
            kubernetes_cluster_id: None,
            kubernetes_namespace: Some("data"),
            workload_kind: "StatefulSet",
            workload_name: "pg-main",
            docker_host_id: None,
            podman_host_id: None,
            allow_create: false,
            settings: WorkloadSettings::default(),
        };
        assert!(writes.upsert_workload_database(&req, now).await.is_none());
        req.workload_identifier = "postgresql|k8s:prod/data/statefulset/pg-main";
        assert!(writes.upsert_workload_database(&req, now).await.is_none());

        // Seed an untouched trace-discovered duplicate holding alias `pg-main.data.svc.cluster.local:5432@prod`
        // AND a user-owned endpoint that must NOT be taken over.
        let trace_ep = parse_endpoint(
            "pg-main.data.svc.cluster.local:5432",
            "postgresql",
            Some("prod"),
            None,
        )
        .ok_or("expected cluster-scoped trace endpoint")?;
        let user_ep = parse_endpoint("user-owned.example.com:5432", "postgresql", None, None)
            .ok_or("expected user endpoint")?;
        let _ = writes
            .create_row(
                project_id,
                crate::database_servers::NewDatabaseServer {
                    system: "postgresql",
                    endpoint: &trace_ep,
                    display_name: None,
                    source: crate::database_servers::DiscoverySource::ClientSpans,
                    collector: None,
                },
                now - ChronoDuration::hours(2),
            )
            .await?;
        let (user_row, _) = writes
            .create_row(
                project_id,
                crate::database_servers::NewDatabaseServer {
                    system: "postgresql",
                    endpoint: &user_ep,
                    display_name: Some("Manual DB"),
                    source: crate::database_servers::DiscoverySource::ClientSpans,
                    collector: None,
                },
                now - ChronoDuration::hours(2),
            )
            .await?
            .ok_or("expected user DatabaseServer")?;
        sqlx::query(
            r#"UPDATE "DatabaseServerEndpoint" SET source = 'user' WHERE "databaseServerId" = $1"#,
        )
        .bind(user_row.id)
        .execute(&pool)
        .await?;

        // Create workload with allow_create = true, claiming new alias + taking over trace duplicate
        // while leaving user-owned alias alone!
        let aliases = vec![
            "pg-new.data.svc.cluster.local:5432@prod".to_string(),
            "pg-old.data.svc.cluster.local:5432@prod".to_string(),
            trace_ep.format(),
            user_ep.format(),
        ];
        let members = vec!["0123456789abcdef".to_string()];
        req.allow_create = true;
        req.aliases = &aliases;
        req.member_keys_seen_now = &members;
        let created = writes
            .upsert_workload_database(&req, now)
            .await
            .ok_or("expected workload DatabaseServer")?;
        assert_eq!(created.instance_count, Some(1));

        // Second upsert 2 hours later drops `pg-old` -> releases stale Kubernetes workload alias
        // and refreshes retained aliases, plus upgrades engine from mysql -> mariadb via docker source.
        let later = now + ChronoDuration::hours(2);
        let retained_aliases = vec!["pg-new.data.svc.cluster.local:5432".to_string()];
        req.aliases = &retained_aliases;
        req.instance_count = 2;
        req.db_version = Some("16.3");
        let updated = writes
            .upsert_workload_database(&req, later)
            .await
            .ok_or("expected updated workload")?;
        assert_eq!(updated.row.id, created.row.id);
        assert_eq!(updated.instance_count, Some(2));

        // Docker workload creation path exercises container feed copy too.
        let docker_req = WorkloadDatabase {
            workload_identifier: "redis|docker:host1/cache",
            db_system: "redis",
            display_name: "cache",
            discovery_source: WorkloadSource::Docker,
            aliases: &[],
            member_keys_seen_now: &members,
            instance_count: 1,
            db_version: Some("7.2"),
            kubernetes_cluster_id: None,
            kubernetes_namespace: None,
            workload_kind: "Compose service",
            workload_name: "shop-cache",
            docker_host_id: None,
            podman_host_id: None,
            allow_create: true,
            settings: WorkloadSettings::default(),
            ..req
        };
        let docker_row = writes
            .upsert_workload_database(&docker_req, now)
            .await
            .ok_or("expected docker workload")?;
        // Adopt same workload with more-specific engine in same family (valkey -> redis family).
        let valkey_req = WorkloadDatabase {
            workload_identifier: "valkey|docker:host1/cache",
            db_system: "valkey",
            ..docker_req
        };
        let adopted = writes
            .upsert_workload_database(&valkey_req, later)
            .await
            .ok_or("expected adopted workload")?;
        assert_eq!(adopted.row.id, docker_row.row.id);
        Ok(())
    }
}
