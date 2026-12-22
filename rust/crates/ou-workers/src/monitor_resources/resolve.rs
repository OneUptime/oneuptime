//! The project's rows the identifiers name (`SeriesResourceLinker.resolveResourceRefs`), what
//! a monitor's configuration names (`resolveResourceContextForMonitor`), and what it was linked
//! to by hand and the network devices it reports on (`resolveLinkedResourcesForMonitor`).
//!
//! Every lookup reads the monitor's own project only, as OneUptime: a stale or hostile
//! identifier can never pull a row in from another project. Lookup only - a monitor naming a
//! host that never sent data links nothing; ingest makes the rows.

use super::kinds::{ResolvedResources, ResourceKind, KIND_COUNT};
use super::refs::{once, series_refs, ResourceRefs};
use super::steps::{step_refs, steps_on_current_values};
use crate::affected_resources::read_for_monitors;
use chrono::{DateTime, Utc};
use futures::future::try_join_all;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// How many rows one lookup reads (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// The most identifiers one batched read names (`MAX_IDENTIFIERS_PER_READ`): each name column
/// is unique in a project (as an id is), so a chunk never comes back cut at `LIMIT_PER_PROJECT`.
const MAX_IDENTIFIERS_PER_READ: usize = LIMIT_PER_PROJECT as usize;

/// Longest text Postgres's `uuid` input accepts: 32 hex digits, up to 7 hyphens, and optional
/// surrounding braces (`UUIDColumnFilter.MAX_UUID_TEXT_LENGTH`).
const MAX_UUID_TEXT_LENGTH: usize = 32 + 7 + 2;

/// The most network devices one monitor is read as bound to (`MAX_BOUND_NETWORK_DEVICES`): a
/// device takes its status from one monitor, and a monitor reports on one device.
const MAX_BOUND_NETWORK_DEVICES: i64 = 10;

/// How a name is matched on its kind's name column (`NameMatchMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameMatch {
    /// Byte for byte: a series' labels, which ingest wrote from the same attribute the row's
    /// name came from.
    Exact,
    /// In any case: a monitor's step, whose identifier a person typed while an agent stamped
    /// the row's name.
    CaseInsensitive,
}

/// The project's rows of one kind with these ids or names, each once, the rows of the ids first
/// (`resolveResourceIds`): each read newest first, as the services read. An id Postgres does not
/// read as one, or a name it cannot hold, fails the read, as it fails Node's.
async fn resolve_kind(
    pool: &PgPool,
    project: Uuid,
    kind: ResourceKind,
    refs: &ResourceRefs,
    name_match: NameMatch,
) -> Result<Vec<String>, sqlx::Error> {
    let mut resolved: Vec<String> = Vec::new();
    let table = kind.table();
    let ids = refs.ids(kind);
    if !ids.is_empty() {
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id"::text FROM "{table}"
               WHERE "projectId" = $1 AND "_id" = ANY($2::text[]::uuid[])
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#
        )))
        .bind(project)
        .bind(ids)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await?;
        resolved.extend(rows);
    }
    let names = refs.names(kind);
    if let (Some(column), false) = (kind.name_column(), names.is_empty()) {
        let (matched, names): (String, Vec<String>) = match name_match {
            NameMatch::Exact => (format!(r#""{column}""#), names.to_vec()),
            NameMatch::CaseInsensitive => (
                format!(r#"LOWER("{column}")"#),
                names
                    .iter()
                    .map(|name| name.to_lowercase().trim().to_string())
                    .collect(),
            ),
        };
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id"::text FROM "{table}"
               WHERE "projectId" = $1 AND {matched} = ANY($2)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#
        )))
        .bind(project)
        .bind(&names)
        .bind(LIMIT_PER_PROJECT)
        .fetch_all(pool)
        .await?;
        resolved.extend(rows);
    }
    Ok(once(resolved))
}

/// The databases of the project that own these canonical endpoints
/// (`resolveDatabaseServerIdsByEndpoint`): an exact match, as the endpoints are stored in the
/// same canonical form, and at most one owner each.
async fn database_servers_by_endpoint(
    pool: &PgPool,
    project: Uuid,
    endpoints: &[String],
) -> Result<Vec<String>, sqlx::Error> {
    let endpoints: Vec<String> = once(
        endpoints
            .iter()
            .filter(|endpoint| !endpoint.is_empty())
            .cloned()
            .collect(),
    );
    if endpoints.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<String> = sqlx::query_scalar(
        r#"SELECT "databaseServerId"::text FROM "DatabaseServerEndpoint"
           WHERE "projectId" = $1 AND "endpoint" = ANY($2)
             AND "databaseServerId" IS NOT NULL AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project)
    .bind(&endpoints)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    Ok(once(rows))
}

/// The project's rows the identifiers name, of each kind (`SeriesResourceLinker
/// .resolveResourceRefs`): one place, so a series' labels and a monitor's configuration can never
/// resolve one identifier to two rows. A database named both by its id and by an endpoint it owns
/// is linked once. Any lookup that fails fails it all, as Node's.
pub async fn resolve_refs(
    pool: &PgPool,
    project: Uuid,
    refs: &ResourceRefs,
    name_match: NameMatch,
) -> Result<ResolvedResources, sqlx::Error> {
    let mut resolved = ResolvedResources::default();
    for kind in ResourceKind::ALL {
        if refs.ids(kind).is_empty() && refs.names(kind).is_empty() {
            continue;
        }
        let ids = resolve_kind(pool, project, kind, refs, name_match).await?;
        resolved.merge(kind, &ids);
    }
    let by_endpoint =
        database_servers_by_endpoint(pool, project, refs.database_endpoints()).await?;
    resolved.merge(ResourceKind::DatabaseServer, &by_endpoint);
    Ok(resolved)
}

/// What a breaching series' labels name, the project's rows they are
/// (`resolveResourcesFromSeriesLabels`): matched byte for byte, as ingest wrote both.
pub async fn series_resources(
    pool: &PgPool,
    project: Uuid,
    labels: &Map<String, Value>,
    monitor_type: &str,
) -> Result<ResolvedResources, sqlx::Error> {
    let refs = series_refs(labels, monitor_type);
    if refs.is_empty() {
        return Ok(ResolvedResources::default());
    }
    resolve_refs(pool, project, &refs, NameMatch::Exact).await
}

/// Parses text PostgreSQL's `uuid` input (`string_to_uuid`) accepts (`UUIDColumnFilter.isUUIDText`):
/// 32 ASCII hex digits in any case with an optional hyphen after each group of four (except the
/// last) and optional matching `{...}` braces.
pub(crate) fn parse_pg_uuid(raw: &str) -> Option<Uuid> {
    if raw.len() > MAX_UUID_TEXT_LENGTH {
        return None;
    }
    let body = match raw.strip_prefix('{') {
        Some(rest) => rest.strip_suffix('}')?,
        None => {
            if raw.ends_with('}') {
                return None;
            }
            raw
        }
    };
    let bytes = body.as_bytes();
    let mut hex = [0u8; 32];
    let mut hex_len = 0usize;
    let mut i = 0usize;
    for group in 0..8 {
        if i + 4 > bytes.len() {
            return None;
        }
        for _ in 0..4 {
            let b = bytes[i];
            if !b.is_ascii_hexdigit() {
                return None;
            }
            hex[hex_len] = b;
            hex_len += 1;
            i += 1;
        }
        if group < 7 && i < bytes.len() && bytes[i] == b'-' {
            i += 1;
        }
    }
    if i != bytes.len() {
        return None;
    }
    let hex_str = std::str::from_utf8(&hex).ok()?;
    Uuid::parse_str(hex_str).ok()
}

/// Whether a series' extracted identifiers can be read together with every other series'
/// (`SeriesResourceLinker.isReadTogether`): every id must be a valid Postgres UUID, no name
/// may contain a NUL byte (which Postgres refuses in text), and there must be no database
/// endpoint references. A series that fails this check is omitted from [`resolve_many_series`]
/// so its record falls back to a per-series [`series_resources`] read and isolates any error to
/// that series alone.
pub(crate) fn is_read_together(refs: &ResourceRefs) -> bool {
    if !refs.database_endpoints().is_empty() {
        return false;
    }
    for kind in ResourceKind::ALL {
        if refs.ids(kind).iter().any(|id| parse_pg_uuid(id).is_none()) {
            return false;
        }
        if refs.names(kind).iter().any(|name| name.contains('\0')) {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone)]
struct BatchRow {
    id: String,
    match_key: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Default)]
struct KindBatchRead {
    rows: Vec<BatchRow>,
    positions: HashMap<String, Vec<usize>>,
}

impl KindBatchRead {
    fn from_chunks(chunks: Vec<Vec<BatchRow>>) -> Self {
        let multi = chunks.len() > 1;
        let mut rows: Vec<BatchRow> = chunks.into_iter().flatten().collect();
        if multi {
            // Each chunk is already newest-first (`ORDER BY "createdAt" DESC`). A stable sort
            // merges chunks in newest-first order while keeping read order on timestamp ties.
            rows.sort_by_key(|a| Reverse(a.created_at));
        }
        let mut positions: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, row) in rows.iter().enumerate() {
            positions
                .entry(row.match_key.clone())
                .or_default()
                .push(idx);
        }
        Self { rows, positions }
    }

    fn ids_for_keys<'a>(&self, keys: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let mut at: BTreeSet<usize> = BTreeSet::new();
        for key in keys {
            if let Some(indices) = self.positions.get(key) {
                at.extend(indices.iter().copied());
            }
        }
        at.into_iter()
            .filter_map(|idx| self.rows.get(idx).map(|row| row.id.clone()))
            .collect()
    }
}

async fn read_kind_by_id(
    pool: &PgPool,
    project: Uuid,
    kind: ResourceKind,
    ids: &[Uuid],
) -> Result<KindBatchRead, sqlx::Error> {
    if ids.is_empty() {
        return Ok(KindBatchRead::default());
    }
    let table = kind.table();
    let sql = format!(
        r#"SELECT "_id"::text AS id, "createdAt" AS created_at
           FROM "{table}"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#
    );
    let chunks = try_join_all(ids.chunks(MAX_IDENTIFIERS_PER_READ).map(|chunk| {
        let sql_ref = sql.as_str();
        async move {
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql_ref))
                .bind(project)
                .bind(chunk)
                .bind(LIMIT_PER_PROJECT)
                .fetch_all(pool)
                .await?;
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let id: String = row.try_get("id")?;
                let created_at: DateTime<Utc> = row.try_get("created_at")?;
                out.push(BatchRow {
                    match_key: id.clone(),
                    id,
                    created_at,
                });
            }
            Ok::<Vec<BatchRow>, sqlx::Error>(out)
        }
    }))
    .await?;
    Ok(KindBatchRead::from_chunks(chunks))
}

async fn read_kind_by_name(
    pool: &PgPool,
    project: Uuid,
    kind: ResourceKind,
    names: &[String],
) -> Result<KindBatchRead, sqlx::Error> {
    let Some(column) = kind.name_column() else {
        return Ok(KindBatchRead::default());
    };
    if names.is_empty() {
        return Ok(KindBatchRead::default());
    }
    let table = kind.table();
    let sql = format!(
        r#"SELECT "_id"::text AS id, "{column}" AS match_key, "createdAt" AS created_at
           FROM "{table}"
           WHERE "projectId" = $1 AND "{column}" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#
    );
    let chunks = try_join_all(names.chunks(MAX_IDENTIFIERS_PER_READ).map(|chunk| {
        let sql_ref = sql.as_str();
        async move {
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql_ref))
                .bind(project)
                .bind(chunk)
                .bind(LIMIT_PER_PROJECT)
                .fetch_all(pool)
                .await?;
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                let id: String = row.try_get("id")?;
                let match_key: Option<String> = row.try_get("match_key")?;
                let created_at: DateTime<Utc> = row.try_get("created_at")?;
                if let Some(match_key) = match_key {
                    out.push(BatchRow {
                        id,
                        match_key,
                        created_at,
                    });
                }
            }
            Ok::<Vec<BatchRow>, sqlx::Error>(out)
        }
    }))
    .await?;
    Ok(KindBatchRead::from_chunks(chunks))
}

/// Resolves the resources of many breaching series together (`SeriesResourceLinker.resolveManySeries`,
/// #10315, #15517): one read per resource kind by id and one by name (chunked by
/// `LIMIT_PER_PROJECT`), all kinds concurrently.
///
/// Returns a vector aligned 1:1 with `series`:
/// - `Some(resolved)` holds the exact same database ids in the exact same order as
///   [`series_resources`] would return for that series alone.
/// - `None` marks a series whose identifiers failed [`is_read_together`] (non-UUID id, NUL byte
///   in a name, or database endpoint ref), so the caller falls back to a per-series read and
///   keeps any error isolated to that series.
pub async fn resolve_many_series(
    pool: &PgPool,
    project: Uuid,
    series: &[&Map<String, Value>],
    monitor_type: &str,
) -> Result<Vec<Option<ResolvedResources>>, sqlx::Error> {
    if series.is_empty() {
        return Ok(Vec::new());
    }

    let mut entries: Vec<Option<ResourceRefs>> = Vec::with_capacity(series.len());
    let mut id_sets: [HashSet<Uuid>; KIND_COUNT] = std::array::from_fn(|_| HashSet::new());
    let mut name_sets: [HashSet<String>; KIND_COUNT] = std::array::from_fn(|_| HashSet::new());
    let mut any_readable = false;

    for labels in series {
        let refs = series_refs(labels, monitor_type);
        if !is_read_together(&refs) {
            entries.push(None);
            continue;
        }
        any_readable = true;
        for kind in ResourceKind::ALL {
            let idx = kind.index();
            for id in refs.ids(kind) {
                if let Some(parsed) = parse_pg_uuid(id) {
                    id_sets[idx].insert(parsed);
                }
            }
            if kind.name_column().is_some() {
                for name in refs.names(kind) {
                    name_sets[idx].insert(name.clone());
                }
            }
        }
        entries.push(Some(refs));
    }

    if !any_readable {
        return Ok(vec![None; series.len()]);
    }

    let ids_by_kind: Vec<Vec<Uuid>> = id_sets
        .into_iter()
        .map(|set| set.into_iter().collect())
        .collect();
    let names_by_kind: Vec<Vec<String>> = name_sets
        .into_iter()
        .map(|set| set.into_iter().collect())
        .collect();

    let kind_reads: Vec<(KindBatchRead, KindBatchRead)> =
        try_join_all(ResourceKind::ALL.into_iter().map(|kind| {
            let idx = kind.index();
            let ids = &ids_by_kind[idx];
            let names = &names_by_kind[idx];
            async move {
                let (by_id, by_name) = tokio::try_join!(
                    read_kind_by_id(pool, project, kind, ids),
                    read_kind_by_name(pool, project, kind, names),
                )?;
                Ok::<(KindBatchRead, KindBatchRead), sqlx::Error>((by_id, by_name))
            }
        }))
        .await?;

    let mut results = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(refs) = entry else {
            results.push(None);
            continue;
        };
        let mut resolved = ResolvedResources::default();
        for kind in ResourceKind::ALL {
            let (by_id, by_name) = &kind_reads[kind.index()];
            let normalized_ids: Vec<String> = refs
                .ids(kind)
                .iter()
                .filter_map(|id| parse_pg_uuid(id).map(|u| u.hyphenated().to_string()))
                .collect();
            let id_rows = by_id.ids_for_keys(normalized_ids.iter().map(String::as_str));
            if !id_rows.is_empty() {
                resolved.merge(kind, &id_rows);
            }
            let name_rows = by_name.ids_for_keys(refs.names(kind).iter().map(String::as_str));
            if !name_rows.is_empty() {
                resolved.merge(kind, &name_rows);
            }
        }
        results.push(Some(resolved));
    }

    Ok(results)
}

/// What a monitor's configuration names (`resolveResourceContextForMonitor`): its steps on their
/// resources' current values, the identifiers they name, and the project's rows those are, a name
/// in any case. None for a monitor whose configuration names nothing, without a read; none when a
/// lookup fails - linking is no reason to fail what opens (Node logs it and goes on).
pub async fn configured_resources(
    pool: &PgPool,
    project: Uuid,
    monitor_id: &str,
    monitor_type: &str,
    monitor_steps: Option<&Value>,
) -> ResolvedResources {
    let current = steps_on_current_values(pool, project, monitor_type, monitor_steps).await;
    let refs = step_refs(monitor_type, current.as_ref().or(monitor_steps));
    if refs.is_empty() {
        return ResolvedResources::default();
    }
    match resolve_refs(pool, project, &refs, NameMatch::CaseInsensitive).await {
        Ok(resolved) => resolved,
        Err(error) => {
            tracing::error!(
                "Failed to resolve affected resources for monitor {monitor_id}: {error}"
            );
            ResolvedResources::default()
        }
    }
}

/// What someone linked the monitor to by hand (Monitor > Overview > Linked Resources,
/// `LinkedAffectedResources.readForMonitors`): what a website, API or synthetic monitor watches,
/// which its configuration cannot name.
pub async fn linked_by_hand(
    pool: &PgPool,
    project: Uuid,
    monitor: Uuid,
) -> Result<ResolvedResources, sqlx::Error> {
    let mut linked = ResolvedResources::default();
    for resource in read_for_monitors(pool, project, &[monitor]).await? {
        if let Some(kind) = ResourceKind::of_linked(resource.resource_type) {
            linked.merge(kind, &[resource.id.to_string()]);
        }
    }
    Ok(linked)
}

/// The network devices a monitor reports on without its steps naming them
/// (`resolveNetworkDevicesTheMonitorReportsOn`): the devices bound to it - whose monitoring
/// method is Monitor (`NetworkDevice.monitorId`) - then the device a discovery import made it for
/// (`autoProvisionedNetworkDeviceId`) and the one a person tied it to (`networkDeviceId`), each
/// once and still the project's.
pub async fn network_devices_reported_on(
    pool: &PgPool,
    project: Uuid,
    monitor: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    let own = sqlx::query(
        r#"SELECT "autoProvisionedNetworkDeviceId", "networkDeviceId" FROM "Monitor"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(monitor)
    .bind(project)
    .fetch_optional(pool)
    .await?;
    let mut own_devices: Vec<Uuid> = Vec::new();
    if let Some(row) = own {
        for column in ["autoProvisionedNetworkDeviceId", "networkDeviceId"] {
            if let Some(device) = row.try_get::<Option<Uuid>, _>(column)? {
                if !own_devices.contains(&device) {
                    own_devices.push(device);
                }
            }
        }
    }
    let bound: Vec<String> = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "monitorId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project)
    .bind(monitor)
    .bind(MAX_BOUND_NETWORK_DEVICES)
    .fetch_all(pool)
    .await?;
    let made_for: Vec<String> = if own_devices.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar(
            r#"SELECT "_id"::text FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC"#,
        )
        .bind(project)
        .bind(&own_devices)
        .fetch_all(pool)
        .await?
    };
    Ok(once(
        bound
            .into_iter()
            .chain(made_for)
            .map(|id| id.to_lowercase())
            .collect(),
    ))
}

/// What a monitor's records are about by hand (`resolveLinkedResourcesForMonitor`): what it was
/// linked to, then the network devices it reports on. A device read that fails costs the devices
/// alone; a read of what it was linked to that fails links nothing.
pub async fn linked_resources(pool: &PgPool, project: Uuid, monitor_id: &str) -> ResolvedResources {
    let Ok(monitor) = Uuid::parse_str(monitor_id) else {
        return ResolvedResources::default();
    };
    let mut linked = match linked_by_hand(pool, project, monitor).await {
        Ok(linked) => linked,
        Err(error) => {
            tracing::error!("Failed to read the linked resources of monitor {monitor_id}: {error}");
            return ResolvedResources::default();
        }
    };
    match network_devices_reported_on(pool, project, monitor).await {
        Ok(devices) => linked.merge(ResourceKind::NetworkDevice, &devices),
        Err(error) => tracing::error!(
            "Failed to read the network devices monitor {monitor_id} reports on: {error}"
        ),
    }
    linked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor_resources::refs::series_refs;
    use serde_json::{json, Map, Value};
    use uuid::Uuid;

    fn labels(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn parse_pg_uuid_matches_postgres_uuid_input_rules() {
        let canonical = Uuid::parse_str("a1b2c3d4-e5f6-4789-abcd-0123456789ef");
        assert!(canonical.is_ok());
        let expected = canonical.ok();

        for valid in [
            "a1b2c3d4-e5f6-4789-abcd-0123456789ef",
            "A1B2C3D4-E5F6-4789-ABCD-0123456789EF",
            "a1b2c3d4e5f64789abcd0123456789ef",
            "{a1b2c3d4-e5f6-4789-abcd-0123456789ef}",
            "{A1B2C3D4E5F64789ABCD0123456789EF}",
            "a1b2-c3d4-e5f6-4789-abcd-0123-4567-89ef",
            "{a1b2-c3d4-e5f6-4789-abcd-0123-4567-89ef}",
        ] {
            assert_eq!(parse_pg_uuid(valid), expected, "should accept {valid}");
        }

        for invalid in [
            "",
            "not-a-uuid",
            "{a1b2c3d4-e5f6-4789-abcd-0123456789ef",
            "a1b2c3d4-e5f6-4789-abcd-0123456789ef}",
            "a1b2c3d4--e5f6-4789-abcd-0123456789ef",
            "a1b2c3d4-e5f6-4789-abcd-0123456789ef-",
            "-a1b2c3d4-e5f6-4789-abcd-0123456789ef",
            "a1b2c3d4-e5f6-4789-abcd-0123456789eg",
            "a1b-2c3d4-e5f6-4789-abcd-0123456789ef",
        ] {
            assert_eq!(parse_pg_uuid(invalid), None, "should reject {invalid}");
        }
    }

    #[test]
    fn is_read_together_excludes_non_uuids_and_nul_names() {
        let valid = series_refs(
            &labels(json!({
                "oneuptime.host.id": "{A1B2C3D4-E5F6-4789-ABCD-0123456789EF}",
                "host.name": "web-01"
            })),
            "Metrics",
        );
        assert!(is_read_together(&valid));

        let bad_id = series_refs(
            &labels(json!({ "oneuptime.host.id": "not-a-uuid" })),
            "Metrics",
        );
        assert!(!is_read_together(&bad_id));

        let nul_name = series_refs(&labels(json!({ "host.name": "web\0bad" })), "Metrics");
        assert!(!is_read_together(&nul_name));

        // On a Docker monitor, host.name is dropped before the check, so a bad host label does
        // not force a per-series fallback.
        let docker_dropped = series_refs(
            &labels(json!({
                "host.name": "web\0bad",
                "oneuptime.docker.host.name": "docker-01"
            })),
            "Docker",
        );
        assert!(is_read_together(&docker_dropped));
    }

    #[tokio::test]
    async fn live_pg_resolves_configured_series_manual_and_network_device_resources(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Project",
            json!({ "_id": project_id, "name": "ResProj", "slug": "resproj" }),
        )
        .await?;

        let host_id = Uuid::new_v4();
        let svc_id = Uuid::new_v4();
        let dev_id = Uuid::new_v4();
        let db_id = Uuid::new_v4();
        let mon_id = Uuid::new_v4();
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Host",
            json!({ "_id": host_id, "projectId": project_id, "name": "Web 01", "slug": "web-01", "hostIdentifier": "web-01.prod" }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Service",
            json!({ "_id": svc_id, "projectId": project_id, "name": "Checkout API", "slug": "checkout-api" }),
        )
        .await?;
        let mon_status_id = Uuid::new_v4();
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "MonitorStatus",
            json!({ "_id": mon_status_id, "projectId": project_id, "name": "Up", "slug": "up", "color": "#22c55e", "priority": 1 }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "NetworkDevice",
            json!({ "_id": dev_id, "projectId": project_id, "name": "Core Switch", "slug": "core-switch", "hostname": "10.0.0.1" }),
        )
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "DatabaseServer",
            json!({ "_id": db_id, "projectId": project_id, "name": "Orders PG", "slug": "orders-pg", "dbSystem": "postgresql", "databaseIdentifier": "pg|orders.example.com:5432" }),
        )
        .await?;
        sqlx::query(
            r#"INSERT INTO "DatabaseServerEndpoint" ("_id", "version", "projectId", "databaseServerId", "endpoint", "isPrimary", "source", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'orders.example.com:5432', TRUE, 'user', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(db_id)
        .execute(&pool)
        .await?;
        crate::test_helpers::seed_row(
            &pool,
            &project_id.to_string(),
            "Monitor",
            json!({ "_id": mon_id, "projectId": project_id, "name": "Core Mon", "slug": "core-mon", "monitorType": "Host", "currentMonitorStatusId": mon_status_id }),
        )
        .await?;
        sqlx::query(r#"INSERT INTO "MonitorHost" ("monitorId", "hostId") VALUES ($1, $2)"#)
            .bind(mon_id)
            .bind(host_id)
            .execute(&pool)
            .await?;

        // 1. resolve_many_series with batchable (by-id, by-name) + non-batchable (bad uuid, NUL byte in name)!
        let s1 = labels(json!({
            "host.name": "web-01.prod",
            "service.name": "Checkout API",
        }));
        let s2 = labels(json!({ "oneuptime.service.id": svc_id.to_string() }));
        let s3 = labels(json!({
            "oneuptime.host.id": "not-a-valid-uuid",
            "service.name": "Checkout API"
        }));
        let s_nul = labels(json!({
            "host.name": "bad\0name",
        }));
        let many =
            resolve_many_series(&pool, project_id, &[&s1, &s2, &s3, &s_nul], "Metrics").await?;
        assert_eq!(many.len(), 4);
        assert!(many[0]
            .as_ref()
            .is_some_and(|r| r.ids(ResourceKind::Host).contains(&host_id.to_string())));
        assert!(many[1]
            .as_ref()
            .is_some_and(|r| r.ids(ResourceKind::Service).contains(&svc_id.to_string())));
        assert!(many[2].is_none());
        assert!(many[3].is_none());
        assert!(resolve_many_series(&pool, project_id, &[], "Metrics")
            .await?
            .is_empty());

        // 2. series_resources directly + configured_resources database endpoint lookup!
        let one = series_resources(&pool, project_id, &s1, "Metrics").await?;
        assert!(one.ids(ResourceKind::Host).contains(&host_id.to_string()));
        assert!(series_resources(&pool, project_id, &Map::new(), "Metrics")
            .await?
            .is_empty());

        let trace_db_steps = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": { "traceMonitor": { "attributes": {
                    "server.address": "orders.example.com",
                    "server.port": "5432",
                    "db.system": "postgresql"
                } } }
            }] }
        });
        let db_cfg = configured_resources(
            &pool,
            project_id,
            &mon_id.to_string(),
            "Traces",
            Some(&trace_db_steps),
        )
        .await;
        assert!(db_cfg
            .ids(ResourceKind::DatabaseServer)
            .contains(&db_id.to_string()));

        // 3. configured_resources (Host step with renamed resourceId).
        let host_steps = json!({
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": { "hostMonitor": { "hostIdentifier": "old-name", "resourceId": host_id.to_string() } }
            }] }
        });
        let cfg = configured_resources(
            &pool,
            project_id,
            &mon_id.to_string(),
            "Host",
            Some(&host_steps),
        )
        .await;
        assert!(cfg.ids(ResourceKind::Host).contains(&host_id.to_string()));

        // 4. linked_by_hand, network_devices_reported_on, and linked_resources.
        sqlx::query(r#"UPDATE "Monitor" SET "networkDeviceId" = $2 WHERE "_id" = $1"#)
            .bind(mon_id)
            .bind(dev_id)
            .execute(&pool)
            .await?;
        let manual = linked_by_hand(&pool, project_id, mon_id).await?;
        assert!(manual
            .ids(ResourceKind::Host)
            .contains(&host_id.to_string()));

        let reported = network_devices_reported_on(&pool, project_id, mon_id).await?;
        assert!(reported.contains(&dev_id.to_string()));

        let linked = linked_resources(&pool, project_id, &mon_id.to_string()).await;
        assert!(linked
            .ids(ResourceKind::Host)
            .contains(&host_id.to_string()));
        assert!(linked
            .ids(ResourceKind::NetworkDevice)
            .contains(&dev_id.to_string()));
        assert!(linked_resources(&pool, project_id, "not-a-uuid")
            .await
            .is_empty());

        // 5. Unreachable pool falls back gracefully (never panics or crashes caller).
        let bad_pool = crate::test_helpers::unreachable_pg_pool()?;
        assert!(series_resources(&bad_pool, project_id, &s1, "Metrics")
            .await
            .is_err());
        assert!(linked_by_hand(&bad_pool, project_id, mon_id).await.is_err());
        assert!(linked_resources(&bad_pool, project_id, &mon_id.to_string())
            .await
            .is_empty());
        assert!(network_devices_reported_on(&bad_pool, project_id, mon_id)
            .await
            .is_err());
        assert!(configured_resources(
            &bad_pool,
            project_id,
            &mon_id.to_string(),
            "Host",
            Some(&host_steps)
        )
        .await
        .is_empty());
        Ok(())
    }
}
