//! Resolves which OneUptime records a security case, event, or entity names
//! (Node's `Server/Utils/SecurityEvent/Connections/SecurityConnectedRecords.ts`).

use super::match_rules::{
    get_connection_value_key, get_monitor_mention_texts, get_monitor_target_hosts,
    get_security_connection_lookups, match_address, match_host_name, match_monitor_target,
    match_resource_id, read_cloud_endpoint_hosts, record_reports_address, was_looked_up_everywhere,
    SecurityConnectionLookups, SecurityConnectionVerdict,
};
pub use super::records_logs::read_names_of_log_resources;
use super::records_logs::{match_log_owners, match_log_resources, match_members};
use super::{
    is_refused_db_error, SecurityConnectionCertainty, SecurityConnectionKind,
    SecurityConnectionReason, SecurityLogOwner, SecurityLogResource,
};
use crate::security_automatic_response::signed_in::address_spellings;
use crate::security_data_hooks::common::{id_of, object, select, table};
use crate::security_signals::entities::{
    SecurityEntity, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_OTHER, ENTITY_URL,
};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, SecurityAddressScope,
};
use ou_security::log_parsers::helpers::get_resource_id_match_key;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Most rows one lookup read returns (`MAX_ROWS_PER_READ`).
pub const MAX_ROWS_PER_READ: u32 = 50;
/// Most rows read to count how many records hold one address (`MAX_ADDRESS_HOLDERS_READ`).
pub const MAX_ADDRESS_HOLDERS_READ: u32 = 25;
/// Most monitors read whose steps mention a value (`MAX_MONITORS_READ`).
pub const MAX_MONITORS_READ: u32 = 200;

/// Monitor's current status (`SecurityConnectionStatusJson`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(serde::Deserialize))]
#[serde(rename_all = "camelCase")]
pub struct SecurityConnectionStatusJson {
    /// Monitor status name.
    pub name: String,
    /// Monitor status hex color.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// One way a security entity meets a record (`SecurityConnectionMatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityConnectionMatch {
    /// Entity that matched.
    pub entity: SecurityEntity,
    /// Exact or Possible.
    pub certainty: SecurityConnectionCertainty,
    /// Match reason.
    pub reason: SecurityConnectionReason,
    /// Value held by the record that matched.
    pub matched_value: String,
}

/// One OneUptime record a security value names, with every way it matches (`SecurityConnectedRecord`).
#[derive(Debug, Clone)]
pub struct SecurityConnectedRecord {
    /// Record kind.
    pub kind: SecurityConnectionKind,
    /// Record UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Identifying key where different from `name` (`hostIdentifier`, `clusterIdentifier`, etc.).
    pub identity: Option<String>,
    /// Current monitor status, when `kind == Monitor`.
    pub status: Option<SecurityConnectionStatusJson>,
    /// Best certainty across `matches`.
    pub certainty: SecurityConnectionCertainty,
    /// Ordered match explanations (exact first, then reason order).
    pub matches: Vec<SecurityConnectionMatch>,
}

/// Result of resolving connected records (`SecurityConnectedRecordsResult`).
#[derive(Debug, Clone, Default)]
pub struct SecurityConnectedRecordsResult {
    /// Exact connections first, then by kind order, then by name.
    pub records: Vec<SecurityConnectedRecord>,
    /// Looked-up entities that matched no record and whose lookup kinds were all readable.
    pub unmatched: Vec<SecurityEntity>,
    /// Record kinds refused by caller permissions/plan.
    pub unreadable_kinds: Vec<SecurityConnectionKind>,
    /// Record kinds that failed to read.
    pub failed_kinds: Vec<SecurityConnectionKind>,
}

/// Maps a telemetry `ServiceType` string to its [`SecurityConnectionKind`] (`getLogResourceKind`).
pub fn get_log_resource_kind(service_type: &str) -> Option<SecurityConnectionKind> {
    match service_type {
        "OpenTelemetry" => Some(SecurityConnectionKind::Service),
        "Host" => Some(SecurityConnectionKind::Host),
        "DockerHost" => Some(SecurityConnectionKind::DockerHost),
        "PodmanHost" => Some(SecurityConnectionKind::PodmanHost),
        "KubernetesCluster" => Some(SecurityConnectionKind::KubernetesCluster),
        "OpenStackCloud" => Some(SecurityConnectionKind::OpenStackCloud),
        "NetworkDevice" => Some(SecurityConnectionKind::NetworkDevice),
        "CloudResource" => Some(SecurityConnectionKind::CloudResource),
        "ServerlessFunction" => Some(SecurityConnectionKind::ServerlessFunction),
        _ => None,
    }
}

pub(super) fn col_str(row: &PgRow, key: &str) -> String {
    row.get(key)
        .and_then(|v| {
            v.as_str()
                .or_else(|| v.get("value").and_then(Value::as_str))
        })
        .unwrap_or_default()
        .to_string()
}

fn escape_like_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[derive(Default)]
pub(super) struct Collector {
    records: HashMap<String, SecurityConnectedRecord>,
    unreadable: HashSet<SecurityConnectionKind>,
    unreadable_order: Vec<SecurityConnectionKind>,
    failed: HashSet<SecurityConnectionKind>,
    failed_order: Vec<SecurityConnectionKind>,
}

impl Collector {
    fn mark_unreadable(&mut self, kind: SecurityConnectionKind) {
        if self.unreadable.insert(kind) {
            self.unreadable_order.push(kind);
        }
    }

    pub(super) fn mark_failed(&mut self, kind: SecurityConnectionKind) {
        if self.failed.insert(kind) {
            self.failed_order.push(kind);
        }
    }

    pub(super) fn record_error(&mut self, kind: SecurityConnectionKind, error: &DbError) {
        if is_refused_db_error(error) {
            self.mark_unreadable(kind);
        } else {
            self.mark_failed(kind);
            tracing::error!(
                kind = kind.as_str(),
                %error,
                "Security connections: records could not be read"
            );
        }
    }

    pub(super) fn add(
        &mut self,
        kind: SecurityConnectionKind,
        id: String,
        name: String,
        identity: Option<String>,
        status: Option<SecurityConnectionStatusJson>,
        matched: SecurityConnectionMatch,
    ) {
        let key = format!("{}:{id}", kind.as_str());
        let record = self
            .records
            .entry(key)
            .or_insert_with(|| SecurityConnectedRecord {
                kind,
                id,
                name,
                identity,
                status,
                certainty: matched.certainty,
                matches: Vec::new(),
            });

        let match_key = format!(
            "{}|{}",
            get_connection_value_key(&matched.entity.value),
            matched.reason.as_str()
        );
        let is_known = record.matches.iter().any(|existing| {
            format!(
                "{}|{}",
                get_connection_value_key(&existing.entity.value),
                existing.reason.as_str()
            ) == match_key
        });
        if !is_known {
            record.matches.push(matched);
            record.matches.sort_by(|a, b| {
                let a_exact = a.certainty == SecurityConnectionCertainty::Exact;
                let b_exact = b.certainty == SecurityConnectionCertainty::Exact;
                b_exact
                    .cmp(&a_exact)
                    .then_with(|| a.reason.order().cmp(&b.reason.order()))
            });
        }

        record.certainty = if record
            .matches
            .iter()
            .any(|m| m.certainty == SecurityConnectionCertainty::Exact)
        {
            SecurityConnectionCertainty::Exact
        } else {
            SecurityConnectionCertainty::Possible
        };
    }

    fn into_records(
        self,
    ) -> (
        Vec<SecurityConnectedRecord>,
        Vec<SecurityConnectionKind>,
        Vec<SecurityConnectionKind>,
    ) {
        let mut records: Vec<SecurityConnectedRecord> = self.records.into_values().collect();
        records.sort_by(|a, b| {
            let a_exact = a.certainty == SecurityConnectionCertainty::Exact;
            let b_exact = b.certainty == SecurityConnectionCertainty::Exact;
            b_exact
                .cmp(&a_exact)
                .then_with(|| a.kind.order().cmp(&b.kind.order()))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        (records, self.unreadable_order, self.failed_order)
    }
}

struct NamedRow {
    id: String,
    name: String,
    identity: Option<String>,
    names: Vec<String>,
}

fn add_name_matches(
    collector: &mut Collector,
    kind: SecurityConnectionKind,
    rows: &[NamedRow],
    lookups: &SecurityConnectionLookups,
    exact_reason: SecurityConnectionReason,
    allow_short_name: bool,
) {
    for row in rows {
        for host_name in &lookups.host_names {
            let entity = lookups
                .host_name_entities
                .get(host_name)
                .cloned()
                .unwrap_or_else(|| SecurityEntity::new(ENTITY_HOST, host_name));
            let mut best: Option<(SecurityConnectionVerdict, String)> = None;
            for name in &row.names {
                let Some(verdict) = match_host_name(
                    host_name,
                    Some(&entity.entity_type),
                    Some(name),
                    exact_reason,
                ) else {
                    continue;
                };
                if !allow_short_name && verdict.reason == SecurityConnectionReason::ShortHostName {
                    continue;
                }
                let replace = match &best {
                    None => true,
                    Some((prev, _)) => {
                        verdict.certainty == SecurityConnectionCertainty::Exact
                            && prev.certainty != SecurityConnectionCertainty::Exact
                    }
                };
                if replace {
                    best = Some((verdict, name.trim().to_string()));
                }
            }
            if let Some((verdict, matched_name)) = best {
                collector.add(
                    kind,
                    row.id.clone(),
                    row.name.clone(),
                    row.identity.clone(),
                    None,
                    SecurityConnectionMatch {
                        entity,
                        certainty: verdict.certainty,
                        reason: verdict.reason,
                        matched_value: matched_name,
                    },
                );
            }
        }
    }
}

struct CallerIdsQuery<'a> {
    table_name: &'a str,
    project_id: Uuid,
    ids: &'a [Uuid],
    columns: &'a [&'a str],
    extra_select: Option<serde_json::Map<String, Value>>,
    sort: Option<serde_json::Map<String, Value>>,
    limit: u32,
}

/// Runs a caller-scoped `PgService::find_by` for candidate `ids` (preserving RBAC refusal even
/// when `ids` is empty!).
async fn find_ids_as_caller(
    service: &PgService,
    query: CallerIdsQuery<'_>,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    if query.ids.is_empty() && props.is_root {
        return Ok(Vec::new());
    }
    let tbl = table(query.table_name)?;
    let id_strings: Vec<String> = query.ids.iter().map(Uuid::to_string).collect();
    let filter = object([
        ("projectId", json!(query.project_id.to_string())),
        ("_id", json!({ "_type": "Includes", "value": id_strings })),
    ]);
    let mut sel = select(query.columns);
    if let Some(extra) = query.extra_select {
        for (k, v) in extra {
            sel.insert(k, v);
        }
    }
    service
        .find_by(
            tbl,
            filter,
            Some(&sel),
            query.sort.as_ref(),
            0,
            query.limit,
            props,
            false,
        )
        .await
        .map(|res| res.rows)
}

pub(super) async fn find_simple_ids_as_caller(
    service: &PgService,
    table_name: &str,
    project_id: Uuid,
    ids: &[Uuid],
    columns: &[&str],
    limit: u32,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, DbError> {
    find_ids_as_caller(
        service,
        CallerIdsQuery {
            table_name,
            project_id,
            ids,
            columns,
            extra_select: None,
            sort: None,
            limit,
        },
        props,
    )
    .await
}

/// Finds candidate IDs in `table_name` where any of `columns` case-insensitively equals one of
/// `exact_values` or starts with one of `prefixes` (`<bare>.`), bounded per column read.
pub(super) async fn candidate_ids_by_text_columns(
    pool: &PgPool,
    table_name: &str,
    columns: &[&str],
    project_id: Uuid,
    exact_values: &[String],
    prefixes: &[String],
    limit: u32,
) -> Result<Vec<Uuid>, DbError> {
    let mut ids: Vec<Uuid> = Vec::new();
    let mut seen: HashSet<Uuid> = HashSet::new();
    let lowered: Vec<String> = exact_values.iter().map(|v| v.to_lowercase()).collect();
    let like_patterns: Vec<String> = prefixes
        .iter()
        .map(|p| format!("{}.%", escape_like_literal(&p.to_lowercase())))
        .collect();

    for col in columns {
        if !lowered.is_empty() {
            let sql = format!(
                r#"SELECT "_id" FROM "{table_name}"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND LOWER("{col}") = ANY($2::text[])
                   LIMIT $3"#
            );
            let found: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(project_id)
                .bind(&lowered)
                .bind(i64::from(limit))
                .fetch_all(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            for id in found {
                if seen.insert(id) {
                    ids.push(id);
                }
            }
        }
        if !like_patterns.is_empty() {
            let sql = format!(
                r#"SELECT "_id" FROM "{table_name}"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND LOWER("{col}") LIKE ANY($2::text[])
                   LIMIT $3"#
            );
            let found: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(project_id)
                .bind(&like_patterns)
                .bind(i64::from(limit))
                .fetch_all(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
            for id in found {
                if seen.insert(id) {
                    ids.push(id);
                }
            }
        }
    }
    Ok(ids)
}

/// Finds candidate IDs where `CAST(col AS text)` case-insensitively contains any of `needles`.
pub(crate) async fn candidate_ids_by_text_contains(
    pool: &PgPool,
    table_name: &str,
    column: &str,
    project_id: Uuid,
    needles: &[String],
    extra_where: &str,
    limit: u32,
) -> Result<Vec<Uuid>, DbError> {
    if needles.is_empty() {
        return Ok(Vec::new());
    }
    let patterns: Vec<String> = needles
        .iter()
        .map(|n| format!("%{}%", escape_like_literal(&n.to_lowercase())))
        .collect();
    let sql = format!(
        r#"SELECT "_id" FROM "{table_name}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL {extra_where}
             AND LOWER(COALESCE("{column}"::text, '')) LIKE ANY($2::text[])
           LIMIT $3"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(&patterns)
        .bind(i64::from(limit))
        .fetch_all(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))
}

struct RecordResolveRequest<'a> {
    pool: &'a PgPool,
    service: &'a PgService,
    project_id: Uuid,
    entities: &'a [SecurityEntity],
    log_resources: &'a [SecurityLogResource],
    log_owners: &'a [SecurityLogOwner],
    props: &'a InteractionProps,
    only_linkable: bool,
}

/// Resolves every OneUptime record named by `entities`, `log_resources`, and `log_owners`
/// (`SecurityConnectedRecords.resolve`).
pub async fn resolve_connected_records(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    entities: &[SecurityEntity],
    log_resources: &[SecurityLogResource],
    log_owners: &[SecurityLogOwner],
    props: &InteractionProps,
) -> SecurityConnectedRecordsResult {
    resolve_connected_records_inner(&RecordResolveRequest {
        pool,
        service,
        project_id,
        entities,
        log_resources,
        log_owners,
        props,
        only_linkable: false,
    })
    .await
}

/// Resolves only the Affected Resources kinds that can link onto an `Incident` or `Alert`
/// (skipping monitors, project members, serverless functions, short-name prefix scans, and
/// private addresses that can never yield an `Exact` link).
pub async fn resolve_linkable_records(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    entities: &[SecurityEntity],
    log_resources: &[SecurityLogResource],
    log_owners: &[SecurityLogOwner],
    props: &InteractionProps,
) -> SecurityConnectedRecordsResult {
    resolve_connected_records_inner(&RecordResolveRequest {
        pool,
        service,
        project_id,
        entities,
        log_resources,
        log_owners,
        props,
        only_linkable: true,
    })
    .await
}

async fn resolve_connected_records_inner(
    req: &RecordResolveRequest<'_>,
) -> SecurityConnectedRecordsResult {
    let RecordResolveRequest {
        pool,
        service,
        project_id,
        entities,
        log_resources,
        log_owners,
        props,
        only_linkable,
    } = *req;
    let lookups = get_security_connection_lookups(entities);
    let mut collector = Collector::default();

    match_names(
        pool,
        service,
        project_id,
        &lookups,
        props,
        only_linkable,
        &mut collector,
    )
    .await;
    match_addresses(
        pool,
        service,
        project_id,
        &lookups,
        props,
        only_linkable,
        &mut collector,
    )
    .await;
    match_cloud_resources(pool, service, project_id, &lookups, props, &mut collector).await;
    if !only_linkable {
        match_monitors(pool, service, project_id, &lookups, props, &mut collector).await;
        match_members(pool, service, project_id, &lookups, props, &mut collector).await;
    }
    match_log_resources(
        service,
        project_id,
        log_resources,
        props,
        only_linkable,
        &mut collector,
    )
    .await;
    match_log_owners(
        pool,
        service,
        project_id,
        log_owners,
        props,
        only_linkable,
        &mut collector,
    )
    .await;

    let (records, unreadable_kinds, failed_kinds) = collector.into_records();
    let mut matched_values: HashSet<String> = HashSet::new();
    for record in &records {
        for m in &record.matches {
            matched_values.insert(get_connection_value_key(&m.entity.value));
        }
    }
    let unsure_kinds: HashSet<SecurityConnectionKind> = unreadable_kinds
        .iter()
        .chain(failed_kinds.iter())
        .copied()
        .collect();
    let unmatched = lookups
        .looked_up
        .into_iter()
        .filter(|entity| {
            !matched_values.contains(&get_connection_value_key(&entity.value))
                && was_looked_up_everywhere(entity, &unsure_kinds)
        })
        .collect();

    SecurityConnectedRecordsResult {
        records,
        unmatched,
        unreadable_kinds,
        failed_kinds,
    }
}

async fn match_host_family_names(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    lookups: &SecurityConnectionLookups,
    props: &InteractionProps,
    only_linkable: bool,
    collector: &mut Collector,
) {
    let allow_short = !only_linkable;
    let query_values = if only_linkable {
        &lookups.host_names
    } else {
        &lookups.host_name_query_values
    };
    let prefixes: &[String] = if only_linkable {
        &[]
    } else {
        &lookups.host_name_prefixes
    };

    for (kind, tbl_name) in [
        (SecurityConnectionKind::Host, "Host"),
        (SecurityConnectionKind::DockerHost, "DockerHost"),
        (SecurityConnectionKind::PodmanHost, "PodmanHost"),
    ] {
        let res = async {
            let ids = candidate_ids_by_text_columns(
                pool,
                tbl_name,
                &["hostIdentifier", "name"],
                project_id,
                query_values,
                prefixes,
                MAX_ROWS_PER_READ,
            )
            .await?;
            let limit = u32::try_from(ids.len().max(1)).unwrap_or(MAX_ROWS_PER_READ);
            find_simple_ids_as_caller(
                service,
                tbl_name,
                project_id,
                &ids,
                &["_id", "name", "hostIdentifier"],
                limit,
                props,
            )
            .await
        }
        .await;
        match res {
            Ok(rows) => {
                let named: Vec<NamedRow> = rows
                    .iter()
                    .filter_map(|row| {
                        let id = id_of(row, "_id")?;
                        let name = col_str(row, "name");
                        let ident = col_str(row, "hostIdentifier");
                        let display = if !name.is_empty() {
                            name.clone()
                        } else {
                            ident.clone()
                        };
                        Some(NamedRow {
                            id,
                            name: display,
                            identity: (!ident.is_empty()).then(|| ident.clone()),
                            names: vec![ident, name],
                        })
                    })
                    .collect();
                add_name_matches(
                    collector,
                    kind,
                    &named,
                    lookups,
                    SecurityConnectionReason::HostName,
                    allow_short,
                );
            }
            Err(error) => collector.record_error(kind, &error),
        }
    }
}

async fn match_cluster_and_cloud_names(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    lookups: &SecurityConnectionLookups,
    props: &InteractionProps,
    collector: &mut Collector,
) {
    let k8s_res = async {
        let ids = candidate_ids_by_text_columns(
            pool,
            "KubernetesCluster",
            &["clusterIdentifier"],
            project_id,
            &lookups.host_names,
            &[],
            MAX_ROWS_PER_READ,
        )
        .await?;
        let limit = u32::try_from(ids.len().max(1)).unwrap_or(MAX_ROWS_PER_READ);
        find_simple_ids_as_caller(
            service,
            "KubernetesCluster",
            project_id,
            &ids,
            &["_id", "name", "clusterIdentifier"],
            limit,
            props,
        )
        .await
    }
    .await;
    match k8s_res {
        Ok(rows) => {
            let named: Vec<NamedRow> = rows
                .iter()
                .filter_map(|row| {
                    let id = id_of(row, "_id")?;
                    let name = col_str(row, "name");
                    let ident = col_str(row, "clusterIdentifier");
                    let display = if !name.is_empty() {
                        name
                    } else {
                        ident.clone()
                    };
                    Some(NamedRow {
                        id,
                        name: display,
                        identity: (!ident.is_empty()).then(|| ident.clone()),
                        names: vec![ident],
                    })
                })
                .collect();
            add_name_matches(
                collector,
                SecurityConnectionKind::KubernetesCluster,
                &named,
                lookups,
                SecurityConnectionReason::ClusterName,
                false,
            );
        }
        Err(error) => collector.record_error(SecurityConnectionKind::KubernetesCluster, &error),
    }

    let os_res = async {
        let ids = candidate_ids_by_text_columns(
            pool,
            "OpenStackCloud",
            &["name"],
            project_id,
            &lookups.host_names,
            &[],
            MAX_ROWS_PER_READ,
        )
        .await?;
        let limit = u32::try_from(ids.len().max(1)).unwrap_or(MAX_ROWS_PER_READ);
        find_simple_ids_as_caller(
            service,
            "OpenStackCloud",
            project_id,
            &ids,
            &["_id", "name"],
            limit,
            props,
        )
        .await
    }
    .await;
    match os_res {
        Ok(rows) => {
            let named: Vec<NamedRow> = rows
                .iter()
                .filter_map(|row| {
                    let id = id_of(row, "_id")?;
                    let name = col_str(row, "name");
                    Some(NamedRow {
                        id,
                        name: name.clone(),
                        identity: (!name.is_empty()).then(|| name.clone()),
                        names: vec![name],
                    })
                })
                .collect();
            add_name_matches(
                collector,
                SecurityConnectionKind::OpenStackCloud,
                &named,
                lookups,
                SecurityConnectionReason::CloudName,
                false,
            );
        }
        Err(error) => collector.record_error(SecurityConnectionKind::OpenStackCloud, &error),
    }
}

async fn match_network_device_names(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    lookups: &SecurityConnectionLookups,
    props: &InteractionProps,
    only_linkable: bool,
    collector: &mut Collector,
) {
    let allow_short = !only_linkable;
    let query_values = if only_linkable {
        &lookups.host_names
    } else {
        &lookups.host_name_query_values
    };
    let prefixes: &[String] = if only_linkable {
        &[]
    } else {
        &lookups.host_name_prefixes
    };

    let nd_res = async {
        let ids = candidate_ids_by_text_columns(
            pool,
            "NetworkDevice",
            &["name", "hostname", "dnsName"],
            project_id,
            query_values,
            prefixes,
            MAX_ROWS_PER_READ,
        )
        .await?;
        let limit = u32::try_from(ids.len().max(1)).unwrap_or(MAX_ROWS_PER_READ);
        find_simple_ids_as_caller(
            service,
            "NetworkDevice",
            project_id,
            &ids,
            &["_id", "name", "hostname", "dnsName"],
            limit,
            props,
        )
        .await
    }
    .await;
    match nd_res {
        Ok(rows) => {
            let named: Vec<NamedRow> = rows
                .iter()
                .filter_map(|row| {
                    let id = id_of(row, "_id")?;
                    let name = col_str(row, "name");
                    let hostname = col_str(row, "hostname");
                    let dns_name = col_str(row, "dnsName");
                    let display = if !name.is_empty() {
                        name.clone()
                    } else {
                        hostname.clone()
                    };
                    Some(NamedRow {
                        id,
                        name: display,
                        identity: None,
                        names: vec![name, hostname, dns_name],
                    })
                })
                .collect();
            add_name_matches(
                collector,
                SecurityConnectionKind::NetworkDevice,
                &named,
                lookups,
                SecurityConnectionReason::DeviceName,
                allow_short,
            );
        }
        Err(error) => collector.record_error(SecurityConnectionKind::NetworkDevice, &error),
    }
}

async fn match_names(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    lookups: &SecurityConnectionLookups,
    props: &InteractionProps,
    only_linkable: bool,
    collector: &mut Collector,
) {
    if lookups.host_names.is_empty() {
        return;
    }
    match_host_family_names(
        pool,
        service,
        project_id,
        lookups,
        props,
        only_linkable,
        collector,
    )
    .await;
    match_cluster_and_cloud_names(pool, service, project_id, lookups, props, collector).await;
    match_network_device_names(
        pool,
        service,
        project_id,
        lookups,
        props,
        only_linkable,
        collector,
    )
    .await;
}

struct AddressHolder {
    kind: SecurityConnectionKind,
    id: Uuid,
    name: String,
    identity: Option<String>,
}

async fn find_host_address_holders(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    address: &str,
    spellings: &[String],
    root: &InteractionProps,
    collector: &mut Collector,
) -> Vec<AddressHolder> {
    let host_res = async {
        let ids = candidate_ids_by_text_contains(
            pool,
            "Host",
            "hostIpAddresses",
            project_id,
            spellings,
            "",
            MAX_ADDRESS_HOLDERS_READ,
        )
        .await?;
        if ids.is_empty() {
            return Ok::<Vec<PgRow>, DbError>(Vec::new());
        }
        find_simple_ids_as_caller(
            service,
            "Host",
            project_id,
            &ids,
            &["_id", "name", "hostIdentifier", "hostIpAddresses"],
            MAX_ADDRESS_HOLDERS_READ,
            root,
        )
        .await
    }
    .await;

    let mut found = Vec::new();
    match host_res {
        Ok(rows) => {
            for row in rows {
                let ips = col_str(&row, "hostIpAddresses");
                if !record_reports_address(Some(&ips), address) {
                    continue;
                }
                if let Some(id) = id_of(&row, "_id").and_then(|s| Uuid::parse_str(&s).ok()) {
                    let name = col_str(&row, "name");
                    let ident = col_str(&row, "hostIdentifier");
                    let display = if !name.is_empty() {
                        name
                    } else {
                        ident.clone()
                    };
                    found.push(AddressHolder {
                        kind: SecurityConnectionKind::Host,
                        id,
                        name: display,
                        identity: (!ident.is_empty()).then_some(ident),
                    });
                }
            }
        }
        Err(error) => collector.record_error(SecurityConnectionKind::Host, &error),
    }
    found
}

async fn find_device_address_holders(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    address: &str,
    spellings: &[String],
    root: &InteractionProps,
    collector: &mut Collector,
) -> Vec<AddressHolder> {
    let device_res = async {
        let polled_ids = candidate_ids_by_text_columns(
            pool,
            "NetworkDevice",
            &["hostname"],
            project_id,
            spellings,
            &[],
            MAX_ADDRESS_HOLDERS_READ,
        )
        .await?;
        let other_ids = candidate_ids_by_text_contains(
            pool,
            "NetworkDevice",
            "otherAddresses",
            project_id,
            spellings,
            "",
            MAX_ADDRESS_HOLDERS_READ,
        )
        .await?;
        let mut combined = Vec::new();
        let mut seen = HashSet::new();
        for id in polled_ids.into_iter().chain(other_ids) {
            if seen.insert(id) {
                combined.push(id);
            }
        }
        if combined.is_empty() {
            return Ok::<Vec<PgRow>, DbError>(Vec::new());
        }
        let limit = u32::try_from(combined.len()).unwrap_or(MAX_ADDRESS_HOLDERS_READ);
        find_simple_ids_as_caller(
            service,
            "NetworkDevice",
            project_id,
            &combined,
            &["_id", "name", "hostname", "otherAddresses"],
            limit,
            root,
        )
        .await
    }
    .await;

    let mut found = Vec::new();
    match device_res {
        Ok(rows) => {
            for row in rows {
                let hostname = col_str(&row, "hostname");
                let other = col_str(&row, "otherAddresses");
                if canonical_address(&hostname).as_deref() != Some(address)
                    && !record_reports_address(Some(&other), address)
                {
                    continue;
                }
                if let Some(id) = id_of(&row, "_id").and_then(|s| Uuid::parse_str(&s).ok()) {
                    let name = col_str(&row, "name");
                    let display = if !name.is_empty() { name } else { hostname };
                    found.push(AddressHolder {
                        kind: SecurityConnectionKind::NetworkDevice,
                        id,
                        name: display,
                        identity: None,
                    });
                }
            }
        }
        Err(error) => collector.record_error(SecurityConnectionKind::NetworkDevice, &error),
    }
    found
}

async fn find_cloud_address_holders(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    address: &str,
    cloud_needles: &[String],
    root: &InteractionProps,
    collector: &mut Collector,
) -> Vec<AddressHolder> {
    let cloud_res = async {
        let ids = candidate_ids_by_text_contains(
            pool,
            "CloudResource",
            "cloudEndpoints",
            project_id,
            cloud_needles,
            "",
            MAX_ADDRESS_HOLDERS_READ,
        )
        .await?;
        if ids.is_empty() {
            return Ok::<Vec<PgRow>, DbError>(Vec::new());
        }
        find_simple_ids_as_caller(
            service,
            "CloudResource",
            project_id,
            &ids,
            &["_id", "name", "cloudEndpoints"],
            MAX_ADDRESS_HOLDERS_READ,
            root,
        )
        .await
    }
    .await;

    match cloud_res {
        Ok(rows) => {
            let mut found_cloud = Vec::new();
            for row in rows {
                let (_, addrs) = read_cloud_endpoint_hosts(row.get("cloudEndpoints"));
                if !addrs.iter().any(|a| a == address) {
                    continue;
                }
                if let Some(id) = id_of(&row, "_id").and_then(|s| Uuid::parse_str(&s).ok()) {
                    found_cloud.push(AddressHolder {
                        kind: SecurityConnectionKind::CloudResource,
                        id,
                        name: col_str(&row, "name"),
                        identity: None,
                    });
                }
            }
            found_cloud
        }
        Err(error) => {
            collector.record_error(SecurityConnectionKind::CloudResource, &error);
            Vec::new()
        }
    }
}

async fn match_addresses(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    lookups: &SecurityConnectionLookups,
    props: &InteractionProps,
    only_linkable: bool,
    collector: &mut Collector,
) {
    if lookups.addresses.is_empty() {
        return;
    }

    let mut entity_by_address: HashMap<String, SecurityEntity> = HashMap::new();
    for entity in &lookups.looked_up {
        if let Some(addr) = canonical_address(&entity.value) {
            entity_by_address
                .entry(addr)
                .or_insert_with(|| entity.clone());
        }
    }

    let root = InteractionProps::root();
    let mut holders: HashMap<String, Vec<AddressHolder>> = HashMap::new();
    let mut cloud_holders: HashMap<String, Vec<AddressHolder>> = HashMap::new();

    for address in &lookups.addresses {
        if only_linkable
            && get_security_address_scope(address) != Some(SecurityAddressScope::Public)
        {
            continue;
        }
        let spellings = {
            let s = address_spellings(address);
            if s.is_empty() {
                vec![address.clone()]
            } else {
                s
            }
        };

        let mut found = find_host_address_holders(
            pool, service, project_id, address, &spellings, &root, collector,
        )
        .await;
        found.extend(
            find_device_address_holders(
                pool, service, project_id, address, &spellings, &root, collector,
            )
            .await,
        );
        holders.insert(address.clone(), found);

        let mut cloud_needles = spellings;
        if let Some(orig) = entity_by_address.get(address) {
            cloud_needles.push(orig.value.clone());
        }
        let found_cloud = find_cloud_address_holders(
            pool,
            service,
            project_id,
            address,
            &cloud_needles,
            &root,
            collector,
        )
        .await;
        cloud_holders.insert(address.clone(), found_cloud);
    }

    let visible = read_visible_ids(
        service,
        project_id,
        props,
        collector,
        holders
            .values()
            .flatten()
            .chain(cloud_holders.values().flatten()),
    )
    .await;

    let mut emit = |address: &str, found: &[AddressHolder]| {
        let Some(verdict) = match_address(address, found.len()) else {
            return;
        };
        let entity = entity_by_address
            .get(address)
            .cloned()
            .unwrap_or_else(|| SecurityEntity::new(ENTITY_IP_ADDRESS, address));
        for holder in found {
            if !visible.contains(&(holder.kind, holder.id)) {
                continue;
            }
            collector.add(
                holder.kind,
                holder.id.to_string(),
                holder.name.clone(),
                holder.identity.clone(),
                None,
                SecurityConnectionMatch {
                    entity: entity.clone(),
                    certainty: verdict.certainty,
                    reason: verdict.reason,
                    matched_value: address.to_string(),
                },
            );
        }
    };

    for (address, found) in &holders {
        emit(address, found);
    }
    for (address, found) in &cloud_holders {
        emit(address, found);
    }
}

async fn read_visible_ids<'a>(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
    collector: &mut Collector,
    holders: impl Iterator<Item = &'a AddressHolder>,
) -> HashSet<(SecurityConnectionKind, Uuid)> {
    let mut all_by_kind: HashMap<SecurityConnectionKind, Vec<Uuid>> = HashMap::new();
    let mut visible: HashSet<(SecurityConnectionKind, Uuid)> = HashSet::new();
    for h in holders {
        if props.reads_everything() {
            visible.insert((h.kind, h.id));
        } else {
            let entry = all_by_kind.entry(h.kind).or_default();
            if !entry.contains(&h.id) {
                entry.push(h.id);
            }
        }
    }
    if props.reads_everything() {
        return visible;
    }

    for (kind, tbl_name) in [
        (SecurityConnectionKind::CloudResource, "CloudResource"),
        (SecurityConnectionKind::Host, "Host"),
        (SecurityConnectionKind::NetworkDevice, "NetworkDevice"),
    ] {
        let Some(ids) = all_by_kind.get(&kind) else {
            continue;
        };
        if ids.is_empty() {
            continue;
        }
        let limit = u32::try_from(ids.len()).unwrap_or(MAX_ADDRESS_HOLDERS_READ);
        match find_simple_ids_as_caller(service, tbl_name, project_id, ids, &["_id"], limit, props)
            .await
        {
            Ok(rows) => {
                for row in rows {
                    if let Some(id) = id_of(&row, "_id").and_then(|s| Uuid::parse_str(&s).ok()) {
                        visible.insert((kind, id));
                    }
                }
            }
            Err(error) => collector.record_error(kind, &error),
        }
    }

    visible
}

async fn match_cloud_resources(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    lookups: &SecurityConnectionLookups,
    props: &InteractionProps,
    collector: &mut Collector,
) {
    if !lookups.resource_ids.is_empty() {
        let mut entity_by_id: HashMap<String, SecurityEntity> = HashMap::new();
        for entity in &lookups.looked_up {
            entity_by_id.insert(get_resource_id_match_key(&entity.value), entity.clone());
        }
        let res = async {
            let ids = candidate_ids_by_text_columns(
                pool,
                "CloudResource",
                &["providerResourceId"],
                project_id,
                &lookups.resource_ids,
                &[],
                MAX_ROWS_PER_READ,
            )
            .await?;
            let limit = u32::try_from(ids.len().max(1)).unwrap_or(MAX_ROWS_PER_READ);
            find_simple_ids_as_caller(
                service,
                "CloudResource",
                project_id,
                &ids,
                &["_id", "name", "providerResourceId"],
                limit,
                props,
            )
            .await
        }
        .await;
        match res {
            Ok(rows) => {
                for row in rows {
                    let Some(id) = id_of(&row, "_id") else {
                        continue;
                    };
                    let name = col_str(&row, "name");
                    let provider_id = col_str(&row, "providerResourceId");
                    let display = if !name.is_empty() {
                        name
                    } else {
                        provider_id.clone()
                    };
                    for resource_id in &lookups.resource_ids {
                        let entity = entity_by_id
                            .get(resource_id)
                            .cloned()
                            .unwrap_or_else(|| SecurityEntity::new(ENTITY_OTHER, resource_id));
                        if let Some(verdict) = match_resource_id(&entity.value, Some(&provider_id))
                        {
                            collector.add(
                                SecurityConnectionKind::CloudResource,
                                id.clone(),
                                display.clone(),
                                None,
                                None,
                                SecurityConnectionMatch {
                                    entity,
                                    certainty: verdict.certainty,
                                    reason: verdict.reason,
                                    matched_value: provider_id.trim().to_string(),
                                },
                            );
                        }
                    }
                }
            }
            Err(error) => collector.record_error(SecurityConnectionKind::CloudResource, &error),
        }
    }

    if !lookups.host_names.is_empty() {
        let res = async {
            let ids = candidate_ids_by_text_contains(
                pool,
                "CloudResource",
                "cloudEndpoints",
                project_id,
                &lookups.host_names,
                "",
                MAX_ROWS_PER_READ,
            )
            .await?;
            let limit = u32::try_from(ids.len().max(1)).unwrap_or(MAX_ROWS_PER_READ);
            find_simple_ids_as_caller(
                service,
                "CloudResource",
                project_id,
                &ids,
                &["_id", "name", "cloudEndpoints"],
                limit,
                props,
            )
            .await
        }
        .await;
        match res {
            Ok(rows) => {
                let named: Vec<NamedRow> = rows
                    .iter()
                    .filter_map(|row| {
                        let id = id_of(row, "_id")?;
                        let (names, _) = read_cloud_endpoint_hosts(row.get("cloudEndpoints"));
                        Some(NamedRow {
                            id,
                            name: col_str(row, "name"),
                            identity: None,
                            names,
                        })
                    })
                    .collect();
                add_name_matches(
                    collector,
                    SecurityConnectionKind::CloudResource,
                    &named,
                    lookups,
                    SecurityConnectionReason::CloudEndpoint,
                    false,
                );
            }
            Err(error) => collector.record_error(SecurityConnectionKind::CloudResource, &error),
        }
    }
}

async fn match_monitors(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    lookups: &SecurityConnectionLookups,
    props: &InteractionProps,
    collector: &mut Collector,
) {
    let mentions = get_monitor_mention_texts(lookups);
    if mentions.is_empty() {
        return;
    }

    let res = async {
        let ids = candidate_ids_by_text_contains(
            pool,
            "Monitor",
            "monitorSteps",
            project_id,
            &mentions,
            r#"AND COALESCE("isArchived", FALSE) = FALSE"#,
            MAX_MONITORS_READ,
        )
        .await?;
        let mut extra = serde_json::Map::new();
        extra.insert(
            "currentMonitorStatus".to_string(),
            json!({ "name": true, "color": true }),
        );
        let sort = object([("name", json!("ASC"))]);
        let limit = u32::try_from(ids.len().max(1)).unwrap_or(MAX_MONITORS_READ);
        find_ids_as_caller(
            service,
            CallerIdsQuery {
                table_name: "Monitor",
                project_id,
                ids: &ids,
                columns: &["_id", "name", "monitorSteps"],
                extra_select: Some(extra),
                sort: Some(sort),
                limit,
            },
            props,
        )
        .await
    }
    .await;

    let rows = match res {
        Ok(rows) => rows,
        Err(error) => {
            collector.record_error(SecurityConnectionKind::Monitor, &error);
            return;
        }
    };

    let mut values: Vec<SecurityEntity> = Vec::new();
    for host_name in &lookups.host_names {
        values.push(
            lookups
                .host_name_entities
                .get(host_name)
                .cloned()
                .unwrap_or_else(|| SecurityEntity::new(ENTITY_HOST, host_name)),
        );
    }
    for host in &lookups.url_hosts {
        values.push(
            lookups
                .url_host_entities
                .get(host)
                .cloned()
                .unwrap_or_else(|| SecurityEntity::new(ENTITY_URL, host)),
        );
    }
    for address in &lookups.addresses {
        let entity = lookups
            .looked_up
            .iter()
            .find(|e| canonical_address(&e.value).as_deref() == Some(address.as_str()))
            .cloned()
            .unwrap_or_else(|| SecurityEntity::new(ENTITY_IP_ADDRESS, address));
        values.push(entity);
    }

    for row in rows {
        let Some(id) = id_of(&row, "_id") else {
            continue;
        };
        let targets = get_monitor_target_hosts(row.get("monitorSteps"));
        let status = row
            .get("currentMonitorStatus")
            .and_then(Value::as_object)
            .and_then(|st| {
                let name = st.get("name").and_then(Value::as_str).unwrap_or_default();
                if name.is_empty() {
                    return None;
                }
                let color = st
                    .get("color")
                    .and_then(|c| {
                        c.as_str()
                            .or_else(|| c.get("value").and_then(Value::as_str))
                    })
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                Some(SecurityConnectionStatusJson {
                    name: name.to_string(),
                    color,
                })
            });
        let monitor_name = col_str(&row, "name");

        for entity in &values {
            let mut best: Option<(SecurityConnectionVerdict, String)> = None;
            for target in &targets {
                let Some(verdict) =
                    match_monitor_target(&entity.value, Some(&entity.entity_type), target)
                else {
                    continue;
                };
                let replace = match &best {
                    None => true,
                    Some((prev, _)) => {
                        verdict.certainty == SecurityConnectionCertainty::Exact
                            && prev.certainty != SecurityConnectionCertainty::Exact
                    }
                };
                if replace {
                    best = Some((verdict, target.clone()));
                }
            }
            if let Some((verdict, target)) = best {
                let display = if !monitor_name.is_empty() {
                    monitor_name.clone()
                } else {
                    target.clone()
                };
                collector.add(
                    SecurityConnectionKind::Monitor,
                    id.clone(),
                    display,
                    None,
                    status.clone(),
                    SecurityConnectionMatch {
                        entity: entity.clone(),
                        certainty: verdict.certainty,
                        reason: verdict.reason,
                        matched_value: target,
                    },
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "records_tests.rs"]
mod records_tests;
