//! Merges the rows of a table that are one into the oldest of them, and builds the unique index
//! that keeps them so (`DuplicateRowMerge`): the hosts of a project whose names differ only in
//! case, with the exceptions that two of them had, and the metrics of a project that two batches
//! created at once.

use super::MAX_DUPLICATE_MERGE_ATTEMPTS;
use crate::bridge_18x::ensure_index_online;
use crate::schema_migrations::MigrationAttemptError;
use crate::PgError;
use chrono::{DateTime, Utc};
use sqlx::{Connection, PgConnection, Postgres, Row, Transaction};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

const MAX_TWIN_RECURSION_DEPTH: usize = 4;
const LIVE_ROWS_ONLY_PREDICATE: &str = r#"("deletedAt" IS NULL)"#;

#[derive(Debug, Clone, Copy)]
struct ColumnsTakenTogetherSpec {
    columns: &'static [&'static str],
    where_sql: &'static str,
}

/// Which rows of a table are one, and what the oldest of them takes from the others.
#[derive(Debug, Clone, Copy)]
struct DuplicateRowsSpec {
    table: &'static str,
    /// What rows that are one have in common, as the unique index compares it.
    key: &'static str,
    /// The rows that the unique index holds.
    held: &'static str,
    /// The columns that name such a row without a foreign key.
    ids_without_fk: &'static [(&'static str, &'static str)],
    /// The newest value there is.
    latest_of: &'static [&'static str],
    /// The oldest row's value, and the newest there is when it has none.
    kept_or_first_of: &'static [&'static str],
    taken_together: &'static [ColumnsTakenTogetherSpec],
    /// When a row was written last.
    latest_by: &'static str,
    index_name: &'static str,
    index_quoted: &'static str,
    index_sql: &'static str,
}

const HOST_ID_COLUMNS_WITHOUT_FK: &[(&str, &str)] = &[
    ("ResourceAiAgent", "resourceId"),
    ("AutoRemediationSuggestion", "resourceId"),
    ("RecommendationDismissal", "resourceId"),
    ("RunnerJob", "resourceId"),
    ("InventoryItem", "resourceId"),
    ("TelemetryException", "primaryEntityId"),
    ("TelemetryUsageBilling", "primaryEntityId"),
];

const REPORTED_BY_EVERY_HOST_AGENT: &[&str] = &[
    "lastSeenAt",
    "otelCollectorStatus",
    "agentVersion",
    "osType",
    "osVersion",
];

const HOST_LATEST_OF: &[&str] = &[
    "lastSeenAt",
    "otelCollectorStatus",
    "agentVersion",
    "osType",
    "osVersion",
    "hostId",
    "hostArch",
    "hostType",
    "hostIpAddresses",
    "cpuCores",
    "totalMemoryBytes",
    "processCount",
    "containerRuntime",
    "dockerHostId",
    "kubernetesClusterId",
    "proxmoxClusterId",
    "deploymentEnvironment",
    "runtimeName",
    "runtimeVersion",
    "cloudProvider",
    "cloudPlatform",
    "cloudRegion",
    "cloudAccountId",
    "collectorInstanceUid",
    "collectorLastContactAt",
    "collectorRegisteredAt",
    "collectorConfigId",
    "collectorConfigVersionId",
    "collectorConfigHash",
    "collectorConfigStatus",
    "collectorConfigError",
    "collectorFailedConfigHash",
    "isCollectorHealthy",
    "collectorHealthError",
    "collectorHostFeatures",
];

const HOST_SET_BY_A_PERSON: &[&str] = &[
    "description",
    "retainTelemetryDataForDays",
    "telemetryRetentionConfig",
];

const HOST_TAKEN_TOGETHER: &[ColumnsTakenTogetherSpec] = &[
    ColumnsTakenTogetherSpec {
        columns: &["isArchived", "archivedAt", "archivedByUserId"],
        where_sql: r#"member."isArchived" IS NOT TRUE"#,
    },
    ColumnsTakenTogetherSpec {
        columns: &[
            "isAiInvestigationEnabled",
            "aiRemediationMode",
            "aiCommandAllowlist",
            "aiAccessConfiguredAt",
        ],
        where_sql: r#"member."aiAccessConfiguredAt" IS NOT NULL"#,
    },
];

const HOSTS: DuplicateRowsSpec = DuplicateRowsSpec {
    table: "Host",
    key: r#""projectId", LOWER("hostIdentifier")"#,
    held: r#""deletedAt" IS NULL"#,
    ids_without_fk: HOST_ID_COLUMNS_WITHOUT_FK,
    latest_of: HOST_LATEST_OF,
    kept_or_first_of: HOST_SET_BY_A_PERSON,
    taken_together: HOST_TAKEN_TOGETHER,
    latest_by: "lastSeenAt",
    index_name: "IDX_host_project_lower_host_identifier",
    index_quoted: r#""IDX_host_project_lower_host_identifier""#,
    index_sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_host_project_lower_host_identifier" ON "Host" ("projectId", LOWER("hostIdentifier")) WHERE "deletedAt" IS NULL"#,
};

const HOST_MERGE_SPECS: &[DuplicateRowsSpec] = &[
    DuplicateRowsSpec {
        table: "DockerHost",
        latest_of: REPORTED_BY_EVERY_HOST_AGENT,
        index_name: "IDX_docker_host_project_lower_host_identifier",
        index_quoted: r#""IDX_docker_host_project_lower_host_identifier""#,
        index_sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_docker_host_project_lower_host_identifier" ON "DockerHost" ("projectId", LOWER("hostIdentifier")) WHERE "deletedAt" IS NULL"#,
        ..HOSTS
    },
    DuplicateRowsSpec {
        table: "PodmanHost",
        latest_of: REPORTED_BY_EVERY_HOST_AGENT,
        index_name: "IDX_podman_host_project_lower_host_identifier",
        index_quoted: r#""IDX_podman_host_project_lower_host_identifier""#,
        index_sql: r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_podman_host_project_lower_host_identifier" ON "PodmanHost" ("projectId", LOWER("hostIdentifier")) WHERE "deletedAt" IS NULL"#,
        ..HOSTS
    },
    HOSTS,
];

/// `METRIC_TYPE_MERGE`. The database deletes a metric, it marks none as deleted.
pub(crate) const METRIC_TYPE_UNIQUE_INDEX_SQL: &str = r#"CREATE UNIQUE INDEX CONCURRENTLY IF NOT EXISTS "IDX_ec9ab273ef86103f8d59c2aad7" ON "MetricType" ("projectId", "name")"#;

const METRIC_TYPES: DuplicateRowsSpec = DuplicateRowsSpec {
    table: "MetricType",
    key: r#""projectId", "name""#,
    held: "TRUE",
    ids_without_fk: &[],
    latest_of: &["isMonotonic", "aggregationTemporality"],
    kept_or_first_of: &[],
    taken_together: &[
        ColumnsTakenTogetherSpec {
            columns: &["description"],
            where_sql: r#"member."description" <> ''"#,
        },
        ColumnsTakenTogetherSpec {
            columns: &["unit"],
            where_sql: r#"member."unit" <> ''"#,
        },
    ],
    latest_by: "updatedAt",
    index_name: "IDX_ec9ab273ef86103f8d59c2aad7",
    index_quoted: r#""IDX_ec9ab273ef86103f8d59c2aad7""#,
    index_sql: METRIC_TYPE_UNIQUE_INDEX_SQL,
};

const EXCEPTION_KEPT_OR_FIRST_OF: &[&str] = &[
    "message",
    "stackTrace",
    "exceptionType",
    "environment",
    "primaryEntityType",
    "aiClassification",
    "aiFixDeclinedAt",
];

const EXCEPTION_TAKEN_TOGETHER: &[ColumnsTakenTogetherSpec] = &[
    ColumnsTakenTogetherSpec {
        columns: &[
            "isArchived",
            "markedAsArchivedAt",
            "markedAsArchivedByUserId",
        ],
        where_sql: r#"member."isArchived" IS NOT TRUE"#,
    },
    ColumnsTakenTogetherSpec {
        columns: &["assignToUserId", "assignToTeamId"],
        where_sql: r#"member."assignToUserId" IS NOT NULL OR member."assignToTeamId" IS NOT NULL"#,
    },
    ColumnsTakenTogetherSpec {
        columns: &["aiExplanation", "aiExplanationGeneratedAt"],
        where_sql: r#"member."aiExplanation" IS NOT NULL"#,
    },
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExceptionTriage {
    pub is_resolved: bool,
    pub marked_as_resolved_at: Option<DateTime<Utc>>,
    pub marked_as_resolved_by_user_id: Option<Uuid>,
    pub resolved_in_release_after: Option<String>,
    pub regressed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExceptionCopyTriage {
    pub triage: ExceptionTriage,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub last_seen_in_release: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExceptionErrorClass {
    pub error_class: Option<String>,
    pub error_class_source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExceptionCounts {
    pub occurance_count: i32,
    pub first_seen_at: Option<DateTime<Utc>>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub first_seen_in_release: Option<String>,
    pub last_seen_in_release: Option<String>,
    pub unhandled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ExceptionTakeIn {
    pub occurance_count: i32,
    pub first_seen_at: Option<DateTime<Utc>>,
    pub first_seen_in_release: String,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub last_seen_in_release: String,
    pub unhandled: bool,
}

#[derive(Debug, Clone)]
struct ExceptionRow {
    id: Uuid,
    counts: ExceptionCounts,
    copy_triage: ExceptionCopyTriage,
    error_class: ExceptionErrorClass,
    merged_into_id: Option<Uuid>,
}

fn rank_error_class_source(source: Option<&str>) -> u8 {
    match source.unwrap_or("") {
        "declared" => 3,
        "manual" => 2,
        "ai" => 1,
        _ => 0,
    }
}

pub(crate) fn fold_twin_error_class(
    kept: &ExceptionErrorClass,
    twin: &ExceptionErrorClass,
) -> ExceptionErrorClass {
    if rank_error_class_source(twin.error_class_source.as_deref())
        > rank_error_class_source(kept.error_class_source.as_deref())
    {
        twin.clone()
    } else {
        kept.clone()
    }
}

fn earliest_dt(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (a, b) {
        (None, other) => other,
        (other, None) => other,
        (Some(x), Some(y)) => Some(if x <= y { x } else { y }),
    }
}

fn latest_dt(a: Option<DateTime<Utc>>, b: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (a, b) {
        (None, other) => other,
        (other, None) => other,
        (Some(x), Some(y)) => Some(if x >= y { x } else { y }),
    }
}

pub(crate) fn take_in(
    total: &ExceptionTakeIn,
    other: &ExceptionCounts,
    occurance_count: i32,
) -> ExceptionTakeIn {
    let mut result = total.clone();
    result.occurance_count = result
        .occurance_count
        .saturating_add(occurance_count.max(0));
    result.first_seen_at = earliest_dt(result.first_seen_at, other.first_seen_at);
    if let Some(ref rel) = other.first_seen_in_release {
        if !rel.is_empty()
            && result.first_seen_at == other.first_seen_at
            && other.first_seen_at.is_some()
        {
            result.first_seen_in_release = rel.clone();
        }
    }
    result.last_seen_at = latest_dt(result.last_seen_at, other.last_seen_at);
    if let Some(ref rel) = other.last_seen_in_release {
        if !rel.is_empty()
            && result.last_seen_at == other.last_seen_at
            && other.last_seen_at.is_some()
        {
            result.last_seen_in_release = rel.clone();
        }
    }
    result.unhandled = result.unhandled || other.unhandled;
    result
}

fn resolved_time_of(copy: &ExceptionCopyTriage) -> Option<DateTime<Utc>> {
    copy.triage.marked_as_resolved_at.or(copy.last_seen_at)
}

pub(crate) fn reopens_resolution(
    resolved: &ExceptionCopyTriage,
    seen_at: Option<DateTime<Utc>>,
    seen_in_release: Option<&str>,
) -> bool {
    let Some(seen_at) = seen_at else {
        return false;
    };
    if let Some(resolved_at) = resolved_time_of(resolved) {
        if seen_at <= resolved_at {
            return false;
        }
    }
    let release_after = resolved
        .triage
        .resolved_in_release_after
        .as_deref()
        .unwrap_or("");
    if release_after.is_empty() {
        return true;
    }
    let release = seen_in_release.unwrap_or("");
    !release.is_empty() && release != release_after
}

type ReopenTimestamps = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);
type UniqueIndexRow = (String, Vec<String>, bool, Option<String>, bool);

fn came_back_at(
    resolved: &ExceptionCopyTriage,
    reopened_by: &[ReopenTimestamps],
) -> Option<DateTime<Utc>> {
    let resolved_at = resolved_time_of(resolved);
    let mut came_back: Option<DateTime<Utc>> = None;
    for &(regressed_at, last_seen_at) in reopened_by {
        let known = match (regressed_at, resolved_at) {
            (Some(reg), None) => Some(reg),
            (Some(reg), Some(res)) if reg > res => Some(reg),
            _ => last_seen_at,
        };
        if let Some(ts) = known {
            if came_back.is_none_or(|cur| ts < cur) {
                came_back = Some(ts);
            }
        }
    }
    came_back
}

pub(crate) fn fold_twin_triage(
    kept: &ExceptionCopyTriage,
    twin: &ExceptionCopyTriage,
) -> ExceptionTriage {
    let copies = [kept, twin];
    let resolved: Vec<&ExceptionCopyTriage> = copies
        .iter()
        .copied()
        .filter(|c| c.triage.is_resolved)
        .collect();

    if resolved.is_empty() {
        let mut out = kept.triage.clone();
        out.regressed_at = latest_dt(kept.triage.regressed_at, twin.triage.regressed_at);
        return out;
    }

    let mut last_resolved = resolved[0];
    for candidate in resolved.iter().skip(1).copied() {
        let cand_time = resolved_time_of(candidate);
        let last_time = resolved_time_of(last_resolved);
        let is_newer = match (cand_time, last_time) {
            (Some(c), Some(l)) => c > l,
            (Some(_), None) => true,
            _ => false,
        };
        if is_newer {
            last_resolved = candidate;
        }
    }

    let reopened_by: Vec<ReopenTimestamps> = copies
        .iter()
        .filter(|c| {
            reopens_resolution(
                last_resolved,
                c.last_seen_at,
                c.last_seen_in_release.as_deref(),
            )
        })
        .map(|c| (c.triage.regressed_at, c.last_seen_at))
        .collect();

    if reopened_by.is_empty() {
        return last_resolved.triage.clone();
    }

    ExceptionTriage {
        is_resolved: false,
        marked_as_resolved_at: None,
        marked_as_resolved_by_user_id: None,
        resolved_in_release_after: None,
        regressed_at: came_back_at(last_resolved, &reopened_by),
    }
}

pub(crate) fn reopened_by_twin(
    survivor: &ExceptionCopyTriage,
    twin_last_seen_at: Option<DateTime<Utc>>,
    twin_last_seen_in_release: Option<&str>,
) -> Option<ExceptionTriage> {
    if !survivor.triage.is_resolved
        || !reopens_resolution(survivor, twin_last_seen_at, twin_last_seen_in_release)
    {
        return None;
    }
    Some(ExceptionTriage {
        is_resolved: false,
        marked_as_resolved_at: None,
        marked_as_resolved_by_user_id: None,
        resolved_in_release_after: None,
        regressed_at: came_back_at(survivor, &[(None, twin_last_seen_at)]),
    })
}

#[derive(Debug, Clone)]
struct Referrer {
    table: String,
    column: String,
}

#[derive(Debug, Clone)]
struct ReferrerUniqueIndex {
    other_columns: Vec<String>,
    is_on_live_rows_only: bool,
    nulls_are_equal: bool,
}

#[derive(Default)]
struct DuplicateMergeCatalog {
    referrers: HashMap<String, Vec<Referrer>>,
    unique_indexes: HashMap<String, Vec<ReferrerUniqueIndex>>,
    has_id_column: HashMap<String, bool>,
    columns_of_tables: HashMap<String, HashSet<String>>,
    is_telemetry_exception: HashMap<String, bool>,
    twins_taken_in: HashSet<(String, Uuid)>,
}

impl DuplicateMergeCatalog {
    async fn get_referrers(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        table: &str,
    ) -> Result<Vec<Referrer>, MigrationAttemptError> {
        if let Some(known) = self.referrers.get(table) {
            return Ok(known.clone());
        }
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT c.conrelid::regclass::text, quote_ident(a.attname) \
               FROM pg_constraint c \
               JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1] \
              WHERE c.contype = 'f' \
                AND c.confrelid = to_regclass($1) \
                AND array_length(c.conkey, 1) = 1 \
              ORDER BY 1, 2",
        )
        .bind(table)
        .fetch_all(&mut **tx)
        .await?;
        let out: Vec<Referrer> = rows
            .into_iter()
            .map(|(t, col)| Referrer {
                table: t,
                column: col,
            })
            .collect();
        self.referrers.insert(table.to_string(), out.clone());
        Ok(out)
    }

    async fn get_columns_without_fk(
        tx: &mut Transaction<'_, Postgres>,
        entries: &[(&str, &str)],
    ) -> Result<Vec<Referrer>, MigrationAttemptError> {
        let mut out = Vec::new();
        for &(table, col) in entries {
            let quoted = format!("\"{table}\"");
            let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                "SELECT to_regclass($1)::text, \
                        (SELECT quote_ident(a.attname) \
                           FROM pg_attribute a \
                          WHERE a.attrelid = to_regclass($1) \
                            AND a.attname = $2 \
                            AND NOT a.attisdropped)",
            )
            .bind(&quoted)
            .bind(col)
            .fetch_optional(&mut **tx)
            .await?;
            if let Some((Some(t), Some(c))) = row {
                out.push(Referrer {
                    table: t,
                    column: c,
                });
            }
        }
        Ok(out)
    }

    async fn get_unique_indexes(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        migration: &str,
        referrer: &Referrer,
    ) -> Result<Vec<ReferrerUniqueIndex>, MigrationAttemptError> {
        let key = format!("{}.{}", referrer.table, referrer.column);
        if let Some(known) = self.unique_indexes.get(&key) {
            return Ok(known.clone());
        }
        let rows: Vec<UniqueIndexRow> = sqlx::query_as(
            "SELECT i.indexrelid::regclass::text, \
                    ARRAY( \
                      SELECT quote_ident(a.attname) \
                        FROM unnest(i.indkey) WITH ORDINALITY AS k(attnum, position) \
                        JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum \
                       ORDER BY k.position \
                    ), \
                    i.indexprs IS NOT NULL, \
                    pg_get_expr(i.indpred, i.indrelid), \
                    COALESCE((to_jsonb(i) ->> 'indnullsnotdistinct')::boolean, false) \
               FROM pg_index i \
              WHERE i.indrelid = to_regclass($1) AND i.indisunique",
        )
        .bind(&referrer.table)
        .fetch_all(&mut **tx)
        .await?;

        let mut indexes = Vec::new();
        for (name, cols, has_exprs, predicate, nulls_are_equal) in rows {
            if !cols.iter().any(|c| c == &referrer.column) {
                continue;
            }
            if has_exprs
                || predicate
                    .as_deref()
                    .is_some_and(|p| p != LIVE_ROWS_ONLY_PREDICATE)
            {
                return Err(MigrationAttemptError {
                    error: PgError::MigrationStatement {
                        migration: migration.to_string(),
                        statement: format!("{}.{}", referrer.table, referrer.column),
                        reason: format!(
                            "DuplicateRowMerge cannot interpret unique index {name} (expression or predicate {predicate:?})"
                        ),
                    },
                    is_lock_contention: false,
                    is_unique_violation: false,
                });
            }
            indexes.push(ReferrerUniqueIndex {
                other_columns: cols.into_iter().filter(|c| c != &referrer.column).collect(),
                is_on_live_rows_only: predicate.as_deref() == Some(LIVE_ROWS_ONLY_PREDICATE),
                nulls_are_equal,
            });
        }
        self.unique_indexes.insert(key, indexes.clone());
        Ok(indexes)
    }

    async fn has_id_column(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        table: &str,
    ) -> Result<bool, MigrationAttemptError> {
        if let Some(&known) = self.has_id_column.get(table) {
            return Ok(known);
        }
        let has_id: bool = sqlx::query_scalar(
            "SELECT EXISTS ( \
               SELECT 1 FROM pg_attribute a \
                WHERE a.attrelid = to_regclass($1) \
                  AND a.attname = '_id' \
                  AND NOT a.attisdropped \
             )",
        )
        .bind(table)
        .fetch_one(&mut **tx)
        .await?;
        self.has_id_column.insert(table.to_string(), has_id);
        Ok(has_id)
    }

    async fn get_columns(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        table: &str,
    ) -> Result<HashSet<String>, MigrationAttemptError> {
        if let Some(known) = self.columns_of_tables.get(table) {
            return Ok(known.clone());
        }
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT a.attname::text \
               FROM pg_attribute a \
              WHERE a.attrelid = to_regclass($1) \
                AND a.attnum > 0 \
                AND NOT a.attisdropped",
        )
        .bind(table)
        .fetch_all(&mut **tx)
        .await?;
        let set: HashSet<String> = names.into_iter().collect();
        self.columns_of_tables
            .insert(table.to_string(), set.clone());
        Ok(set)
    }

    async fn is_telemetry_exception_table(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        table: &str,
    ) -> Result<bool, MigrationAttemptError> {
        if let Some(&known) = self.is_telemetry_exception.get(table) {
            return Ok(known);
        }
        let name: Option<String> = sqlx::query_scalar(
            "SELECT c.relname::text FROM pg_class c WHERE c.oid = to_regclass($1)",
        )
        .bind(table)
        .fetch_optional(&mut **tx)
        .await?;
        let is_exc = name.as_deref() == Some("TelemetryException");
        self.is_telemetry_exception
            .insert(table.to_string(), is_exc);
        Ok(is_exc)
    }
}

struct TakeOverColumnsSpec<'a> {
    table: &'a str,
    kept_id: Uuid,
    member_ids: &'a [Uuid],
    latest_of: &'a [&'a str],
    kept_or_first_of: &'a [&'a str],
    taken_together: &'a [ColumnsTakenTogetherSpec],
    latest_by: &'a str,
}

async fn take_over_columns(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
    spec: &TakeOverColumnsSpec<'_>,
) -> Result<(), MigrationAttemptError> {
    let table = spec.table;
    let kept_id = spec.kept_id;
    let member_ids = spec.member_ids;
    let latest_by = spec.latest_by;
    let seen_last_first = format!(
        r#"ORDER BY member."{latest_by}" DESC NULLS LAST, member."createdAt" ASC, member."_id" ASC"#
    );

    for together in spec.taken_together {
        if together.columns.is_empty() {
            continue;
        }
        let set_clause = together
            .columns
            .iter()
            .map(|c| format!(r#""{c}" = source."{c}""#))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "UPDATE {table} kept \
                SET {set_clause} \
               FROM ( \
                 SELECT member.* FROM {table} member \
                  WHERE member.\"_id\" = ANY($2::uuid[]) AND ({where_sql}) \
                  {seen_last_first} \
                  LIMIT 1 \
               ) source \
              WHERE kept.\"_id\" = $1 \
                AND NOT EXISTS ( \
                  SELECT 1 FROM {table} member \
                   WHERE member.\"_id\" = $1 AND ({where_sql}) \
                )",
            where_sql = together.where_sql,
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(kept_id)
            .bind(member_ids)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &sql, err))?;
    }

    let mut assignments = Vec::new();
    for &col in spec.latest_of {
        let newest = format!(
            r#"(SELECT member."{col}" FROM {table} member WHERE member."_id" = ANY($2::uuid[]) AND member."{col}" IS NOT NULL {seen_last_first} LIMIT 1)"#
        );
        assignments.push(format!(r#""{col}" = COALESCE({newest}, kept."{col}")"#));
    }
    for &col in spec.kept_or_first_of {
        let newest = format!(
            r#"(SELECT member."{col}" FROM {table} member WHERE member."_id" = ANY($2::uuid[]) AND member."{col}" IS NOT NULL {seen_last_first} LIMIT 1)"#
        );
        assignments.push(format!(r#""{col}" = COALESCE(kept."{col}", {newest})"#));
    }

    if assignments.is_empty() {
        return Ok(());
    }

    let sql = format!(
        "UPDATE {table} kept SET {} WHERE kept.\"_id\" = $1",
        assignments.join(", ")
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(kept_id)
        .bind(member_ids)
        .execute(&mut **tx)
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &sql, err))?;
    Ok(())
}

async fn write_exception_triage(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
    table: &str,
    columns: &HashSet<String>,
    exception_id: Uuid,
    triage: &ExceptionTriage,
) -> Result<(), MigrationAttemptError> {
    let mut set_parts = Vec::new();
    let mut param_idx = 0usize;
    let has_resolved = columns.contains("isResolved");
    let has_resolved_at = columns.contains("markedAsResolvedAt");
    let has_resolved_by = columns.contains("markedAsResolvedByUserId");
    let has_release_after = columns.contains("resolvedInReleaseAfter");
    let has_regressed = columns.contains("regressedAt");

    if has_resolved {
        param_idx += 1;
        set_parts.push(format!(r#""isResolved" = ${param_idx}::boolean"#));
    }
    if has_resolved_at {
        param_idx += 1;
        set_parts.push(format!(
            r#""markedAsResolvedAt" = ${param_idx}::timestamptz"#
        ));
    }
    if has_resolved_by {
        param_idx += 1;
        set_parts.push(format!(
            r#""markedAsResolvedByUserId" = ${param_idx}::uuid"#
        ));
    }
    if has_release_after {
        param_idx += 1;
        set_parts.push(format!(r#""resolvedInReleaseAfter" = ${param_idx}::text"#));
    }
    if has_regressed {
        param_idx += 1;
        set_parts.push(format!(r#""regressedAt" = ${param_idx}::timestamptz"#));
    }
    if set_parts.is_empty() {
        return Ok(());
    }
    param_idx += 1;
    let sql = format!(
        r#"UPDATE {table} SET {}, "updatedAt" = now() WHERE "_id" = ${param_idx}::uuid"#,
        set_parts.join(", ")
    );
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()));
    if has_resolved {
        q = q.bind(triage.is_resolved);
    }
    if has_resolved_at {
        q = q.bind(triage.marked_as_resolved_at);
    }
    if has_resolved_by {
        q = q.bind(triage.marked_as_resolved_by_user_id);
    }
    if has_release_after {
        q = q.bind(triage.resolved_in_release_after.as_deref());
    }
    if has_regressed {
        q = q.bind(triage.regressed_at);
    }
    q = q.bind(exception_id);
    q.execute(&mut **tx)
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &sql, err))?;
    Ok(())
}

async fn apply_exception_take_in(
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
    table: &str,
    exception_id: Uuid,
    taken: &ExceptionTakeIn,
) -> Result<(), MigrationAttemptError> {
    let sql = format!(
        r#"UPDATE {table} SET
              "occuranceCount" = COALESCE("occuranceCount", 0) + $1,
              "firstSeenInRelease" = CASE
                WHEN $2::text <> '' AND ("firstSeenAt" IS NULL OR $3::timestamptz < "firstSeenAt") THEN $2::text
                ELSE "firstSeenInRelease" END,
              "lastSeenInRelease" = CASE
                WHEN $4::text <> '' AND ("lastSeenAt" IS NULL OR $5::timestamptz > "lastSeenAt") THEN $4::text
                ELSE "lastSeenInRelease" END,
              "firstSeenAt" = LEAST("firstSeenAt", $3::timestamptz),
              "lastSeenAt" = GREATEST("lastSeenAt", $5::timestamptz),
              "unhandled" = COALESCE("unhandled", false) OR $6::boolean,
              "updatedAt" = now()
            WHERE "_id" = $7"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(taken.occurance_count)
        .bind(&taken.first_seen_in_release)
        .bind(taken.first_seen_at)
        .bind(&taken.last_seen_in_release)
        .bind(taken.last_seen_at)
        .bind(taken.unhandled)
        .bind(exception_id)
        .execute(&mut **tx)
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &sql, err))?;
    Ok(())
}

struct ExceptionTwinContext<'a> {
    migration: &'a str,
    table: &'a str,
    columns: &'a HashSet<String>,
}

async fn lock_exception_twin_rows(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ExceptionTwinContext<'_>,
    kept_id: Uuid,
    twin_id: Uuid,
    has_merges: bool,
) -> Result<Vec<ExceptionRow>, MigrationAttemptError> {
    let col_expr = |name: &str, expr: &str, empty: &str| -> String {
        if ctx.columns.contains(name) {
            expr.to_string()
        } else {
            format!(r#"{empty} AS "{name}""#)
        }
    };
    let select_list = [
        r#""_id" AS "id""#.to_string(),
        r#"COALESCE("occuranceCount", 0)::int AS "occuranceCount""#.to_string(),
        col_expr("firstSeenAt", r#""firstSeenAt""#, "NULL::timestamptz"),
        col_expr("lastSeenAt", r#""lastSeenAt""#, "NULL::timestamptz"),
        col_expr(
            "firstSeenInRelease",
            r#""firstSeenInRelease""#,
            "NULL::text",
        ),
        col_expr("lastSeenInRelease", r#""lastSeenInRelease""#, "NULL::text"),
        col_expr(
            "unhandled",
            r#"COALESCE("unhandled", false) AS "unhandled""#,
            "false",
        ),
        col_expr(
            "isResolved",
            r#"COALESCE("isResolved", false) AS "isResolved""#,
            "false",
        ),
        col_expr(
            "markedAsResolvedAt",
            r#""markedAsResolvedAt""#,
            "NULL::timestamptz",
        ),
        col_expr(
            "markedAsResolvedByUserId",
            r#""markedAsResolvedByUserId""#,
            "NULL::uuid",
        ),
        col_expr(
            "resolvedInReleaseAfter",
            r#""resolvedInReleaseAfter""#,
            "NULL::text",
        ),
        col_expr("regressedAt", r#""regressedAt""#, "NULL::timestamptz"),
        col_expr("errorClass", r#""errorClass""#, "NULL::text"),
        col_expr("errorClassSource", r#""errorClassSource""#, "NULL::text"),
        if has_merges {
            r#""mergedIntoTelemetryExceptionId" AS "mergedIntoId""#.to_string()
        } else {
            r#"NULL::uuid AS "mergedIntoId""#.to_string()
        },
    ]
    .join(", ");

    let table = ctx.table;
    let lock_sql = if has_merges {
        format!(
            r#"SELECT {select_list} FROM {table}
                WHERE "_id" = ANY($1::uuid[])
                   OR "_id" IN (SELECT "mergedIntoTelemetryExceptionId" FROM {table} WHERE "_id" = ANY($1::uuid[]))
                   OR "mergedIntoTelemetryExceptionId" = $2::uuid
                ORDER BY "projectId", "primaryEntityId", "fingerprint"
                FOR UPDATE"#
        )
    } else {
        format!(
            r#"SELECT {select_list} FROM {table}
                WHERE "_id" = ANY($1::uuid[])
                ORDER BY "projectId", "primaryEntityId", "fingerprint"
                FOR UPDATE"#
        )
    };
    let pair_ids = [kept_id, twin_id];
    let pg_rows = if has_merges {
        sqlx::query(sqlx::AssertSqlSafe(lock_sql.as_str()))
            .bind(&pair_ids[..])
            .bind(twin_id)
            .fetch_all(&mut **tx)
            .await
    } else {
        sqlx::query(sqlx::AssertSqlSafe(lock_sql.as_str()))
            .bind(&pair_ids[..])
            .fetch_all(&mut **tx)
            .await
    }
    .map_err(|err| MigrationAttemptError::of_statement(ctx.migration, &lock_sql, err))?;

    let mut rows = Vec::with_capacity(pg_rows.len());
    for row in pg_rows {
        let last_seen_at: Option<DateTime<Utc>> = row.try_get("lastSeenAt")?;
        let last_seen_in_release: Option<String> = row.try_get("lastSeenInRelease")?;
        rows.push(ExceptionRow {
            id: row.try_get("id")?,
            counts: ExceptionCounts {
                occurance_count: row.try_get("occuranceCount")?,
                first_seen_at: row.try_get("firstSeenAt")?,
                last_seen_at,
                first_seen_in_release: row.try_get("firstSeenInRelease")?,
                last_seen_in_release: last_seen_in_release.clone(),
                unhandled: row.try_get("unhandled")?,
            },
            copy_triage: ExceptionCopyTriage {
                triage: ExceptionTriage {
                    is_resolved: row.try_get("isResolved")?,
                    marked_as_resolved_at: row.try_get("markedAsResolvedAt")?,
                    marked_as_resolved_by_user_id: row.try_get("markedAsResolvedByUserId")?,
                    resolved_in_release_after: row.try_get("resolvedInReleaseAfter")?,
                    regressed_at: row.try_get("regressedAt")?,
                },
                last_seen_at,
                last_seen_in_release,
            },
            error_class: ExceptionErrorClass {
                error_class: row.try_get("errorClass")?,
                error_class_source: row.try_get("errorClassSource")?,
            },
            merged_into_id: row.try_get("mergedIntoId")?,
        });
    }
    Ok(rows)
}

async fn unlink_exception_twin_merges(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ExceptionTwinContext<'_>,
    kept_id: Uuid,
    dropped: &ExceptionRow,
    kept_was_merged_into_twin: bool,
    twin_survivor: Option<&ExceptionRow>,
) -> Result<(), MigrationAttemptError> {
    let table = ctx.table;
    if kept_was_merged_into_twin {
        let mut extra = String::new();
        if ctx.columns.contains("mergedAt") {
            extra.push_str(r#", "mergedAt" = NULL"#);
        }
        if ctx.columns.contains("mergedByUserId") {
            extra.push_str(r#", "mergedByUserId" = NULL"#);
        }
        let sql = format!(
            r#"UPDATE {table} SET "mergedIntoTelemetryExceptionId" = NULL{extra}, "updatedAt" = now() WHERE "_id" = $1::uuid"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(kept_id)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(ctx.migration, &sql, err))?;
    }

    if dropped.merged_into_id.is_some() {
        if let Some(ts) = twin_survivor {
            let take_back_sql = format!(
                r#"UPDATE {table} SET "occuranceCount" = GREATEST(0, COALESCE("occuranceCount", 0) - $1), "updatedAt" = now() WHERE "_id" = $2"#
            );
            sqlx::query(sqlx::AssertSqlSafe(take_back_sql.as_str()))
                .bind(dropped.counts.occurance_count.max(0))
                .bind(ts.id)
                .execute(&mut **tx)
                .await
                .map_err(|err| {
                    MigrationAttemptError::of_statement(ctx.migration, &take_back_sql, err)
                })?;
        }
        let clear_sql = format!(
            r#"UPDATE {table} SET "mergedIntoTelemetryExceptionId" = NULL, "updatedAt" = now() WHERE "_id" = $1::uuid"#
        );
        sqlx::query(sqlx::AssertSqlSafe(clear_sql.as_str()))
            .bind(dropped.id)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(ctx.migration, &clear_sql, err))?;
    }
    Ok(())
}

async fn apply_exception_twin_triage_and_class(
    tx: &mut Transaction<'_, Postgres>,
    ctx: &ExceptionTwinContext<'_>,
    kept: &ExceptionRow,
    dropped: &ExceptionRow,
    survivor: Option<&ExceptionRow>,
) -> Result<(), MigrationAttemptError> {
    let kept_triage = fold_twin_triage(&kept.copy_triage, &dropped.copy_triage);
    if kept_triage != kept.copy_triage.triage {
        write_exception_triage(
            tx,
            ctx.migration,
            ctx.table,
            ctx.columns,
            kept.id,
            &kept_triage,
        )
        .await?;
    }

    if let Some(surv) = survivor {
        if let Some(surv_triage) = reopened_by_twin(
            &surv.copy_triage,
            dropped.copy_triage.last_seen_at,
            dropped.copy_triage.last_seen_in_release.as_deref(),
        ) {
            write_exception_triage(
                tx,
                ctx.migration,
                ctx.table,
                ctx.columns,
                surv.id,
                &surv_triage,
            )
            .await?;
        }
    }

    let folded_class = fold_twin_error_class(&kept.error_class, &dropped.error_class);
    if ctx.columns.contains("errorClass")
        && ctx.columns.contains("errorClassSource")
        && folded_class != kept.error_class
    {
        let table = ctx.table;
        let cls_sql = format!(
            r#"UPDATE {table} SET "errorClass" = $1::text, "errorClassSource" = $2::text, "updatedAt" = now() WHERE "_id" = $3::uuid"#
        );
        sqlx::query(sqlx::AssertSqlSafe(cls_sql.as_str()))
            .bind(folded_class.error_class.as_deref())
            .bind(folded_class.error_class_source.as_deref())
            .bind(kept.id)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(ctx.migration, &cls_sql, err))?;
    }

    Ok(())
}

async fn take_in_exception_twin(
    catalog: &mut DuplicateMergeCatalog,
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
    table: &str,
    twin_id: Uuid,
    kept_id: Uuid,
) -> Result<(), MigrationAttemptError> {
    if !catalog.twins_taken_in.insert((table.to_string(), twin_id)) {
        return Ok(());
    }
    let columns = catalog.get_columns(tx, table).await?;

    if columns.contains("lastSeenAt") && columns.contains("createdAt") {
        let kept_or_first: Vec<&str> = EXCEPTION_KEPT_OR_FIRST_OF
            .iter()
            .copied()
            .filter(|c| columns.contains(*c))
            .collect();
        let taken_together: Vec<ColumnsTakenTogetherSpec> = EXCEPTION_TAKEN_TOGETHER
            .iter()
            .copied()
            .filter(|t| t.columns.iter().all(|c| columns.contains(*c)))
            .collect();
        take_over_columns(
            tx,
            migration,
            &TakeOverColumnsSpec {
                table,
                kept_id,
                member_ids: &[kept_id, twin_id],
                latest_of: &[],
                kept_or_first_of: &kept_or_first,
                taken_together: &taken_together,
                latest_by: "lastSeenAt",
            },
        )
        .await?;
    }

    let ctx = ExceptionTwinContext {
        migration,
        table,
        columns: &columns,
    };
    let has_merges = columns.contains("mergedIntoTelemetryExceptionId");
    let rows = lock_exception_twin_rows(tx, &ctx, kept_id, twin_id, has_merges).await?;

    let Some(kept) = rows.iter().find(|r| r.id == kept_id).cloned() else {
        return Ok(());
    };
    let Some(dropped) = rows.iter().find(|r| r.id == twin_id).cloned() else {
        return Ok(());
    };

    let kept_was_merged_into_twin = has_merges && kept.merged_into_id == Some(dropped.id);
    let survivor = if has_merges && !kept_was_merged_into_twin {
        kept.merged_into_id
            .and_then(|sid| rows.iter().find(|r| r.id == sid).cloned())
    } else {
        None
    };
    let twin_survivor = if has_merges {
        dropped
            .merged_into_id
            .and_then(|sid| rows.iter().find(|r| r.id == sid).cloned())
    } else {
        None
    };
    let members: Vec<&ExceptionRow> = if has_merges {
        rows.iter()
            .filter(|r| r.merged_into_id == Some(dropped.id) && r.id != kept.id)
            .collect()
    } else {
        Vec::new()
    };

    let members_count: i32 = members
        .iter()
        .fold(0_i32, |acc, r| acc.saturating_add(r.counts.occurance_count));
    let own_count = dropped
        .counts
        .occurance_count
        .saturating_sub(members_count)
        .saturating_sub(if kept_was_merged_into_twin {
            kept.counts.occurance_count
        } else {
            0
        })
        .max(0);
    let group_count = own_count.saturating_add(members_count);

    unlink_exception_twin_merges(
        tx,
        &ctx,
        kept.id,
        &dropped,
        kept_was_merged_into_twin,
        twin_survivor.as_ref(),
    )
    .await?;

    let kept_take = take_in(
        &ExceptionTakeIn::default(),
        &dropped.counts,
        if survivor.is_some() {
            own_count
        } else {
            group_count
        },
    );
    apply_exception_take_in(tx, migration, table, kept.id, &kept_take).await?;

    if let Some(ref surv) = survivor {
        let surv_take = take_in(&ExceptionTakeIn::default(), &dropped.counts, group_count);
        apply_exception_take_in(tx, migration, table, surv.id, &surv_take).await?;
    }

    if !members.is_empty() {
        let target_id = survivor.as_ref().map(|s| s.id).unwrap_or(kept.id);
        let reparent_sql = format!(
            r#"UPDATE {table} SET "mergedIntoTelemetryExceptionId" = $1::uuid, "updatedAt" = now() WHERE "mergedIntoTelemetryExceptionId" = $2::uuid AND "_id" <> $3::uuid"#
        );
        sqlx::query(sqlx::AssertSqlSafe(reparent_sql.as_str()))
            .bind(target_id)
            .bind(dropped.id)
            .bind(kept.id)
            .execute(&mut **tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &reparent_sql, err))?;
    }

    apply_exception_twin_triage_and_class(tx, &ctx, &kept, &dropped, survivor.as_ref()).await
}

enum MoveRefTask {
    RunList {
        referrers: Vec<Referrer>,
        from_id: Uuid,
        to_id: Uuid,
        depth: usize,
    },
    ProcessReferrer {
        referrer: Referrer,
        from_id: Uuid,
        to_id: Uuid,
        depth: usize,
    },
    TakeInAndRecurse {
        table: String,
        is_exc: bool,
        twin_referrers: Vec<Referrer>,
        twin_id: Uuid,
        kept_id: Uuid,
        next_depth: usize,
    },
    DeleteConflicts {
        table: String,
        matches: String,
        from_id: Uuid,
        to_id: Uuid,
    },
    UpdateReferrer {
        referrer: Referrer,
        from_id: Uuid,
        to_id: Uuid,
    },
}

async fn move_references(
    catalog: &mut DuplicateMergeCatalog,
    tx: &mut Transaction<'_, Postgres>,
    migration: &str,
    referrers: Vec<Referrer>,
    from_id: Uuid,
    to_id: Uuid,
    depth: usize,
) -> Result<(), MigrationAttemptError> {
    let mut stack = vec![MoveRefTask::RunList {
        referrers,
        from_id,
        to_id,
        depth,
    }];

    while let Some(task) = stack.pop() {
        match task {
            MoveRefTask::RunList {
                referrers,
                from_id,
                to_id,
                depth,
            } => {
                for referrer in referrers.into_iter().rev() {
                    stack.push(MoveRefTask::ProcessReferrer {
                        referrer,
                        from_id,
                        to_id,
                        depth,
                    });
                }
            }
            MoveRefTask::ProcessReferrer {
                referrer,
                from_id,
                to_id,
                depth,
            } => {
                let unique_indexes = catalog.get_unique_indexes(tx, migration, &referrer).await?;
                stack.push(MoveRefTask::UpdateReferrer {
                    referrer: referrer.clone(),
                    from_id,
                    to_id,
                });

                let mut index_tasks = Vec::new();
                for index in unique_indexes {
                    let mut conditions: Vec<String> = vec![
                        format!("twin.{} = $1", referrer.column),
                        format!("kept.{} = $2", referrer.column),
                    ];
                    for col in &index.other_columns {
                        if index.nulls_are_equal {
                            conditions.push(format!("kept.{col} IS NOT DISTINCT FROM twin.{col}"));
                        } else {
                            conditions.push(format!("kept.{col} = twin.{col}"));
                        }
                    }
                    if index.is_on_live_rows_only {
                        conditions.push(r#"twin."deletedAt" IS NULL"#.to_string());
                        conditions.push(r#"kept."deletedAt" IS NULL"#.to_string());
                    }
                    let matches = conditions.join(" AND ");

                    let has_id = catalog.has_id_column(tx, &referrer.table).await?;
                    let twin_referrers = if depth + 1 < MAX_TWIN_RECURSION_DEPTH && has_id {
                        catalog.get_referrers(tx, &referrer.table).await?
                    } else {
                        Vec::new()
                    };
                    let is_exc = has_id
                        && catalog
                            .is_telemetry_exception_table(tx, &referrer.table)
                            .await?;

                    let mut sub_tasks = Vec::new();
                    if !twin_referrers.is_empty() || is_exc {
                        let pair_sql = format!(
                            r#"SELECT twin."_id", kept."_id" FROM {t} twin, {t} kept WHERE {matches}"#,
                            t = referrer.table
                        );
                        let pairs: Vec<(Uuid, Uuid)> =
                            sqlx::query_as(sqlx::AssertSqlSafe(pair_sql.as_str()))
                                .bind(from_id)
                                .bind(to_id)
                                .fetch_all(&mut **tx)
                                .await
                                .map_err(|err| {
                                    MigrationAttemptError::of_statement(migration, &pair_sql, err)
                                })?;

                        for (twin_id, kept_id) in pairs {
                            sub_tasks.push(MoveRefTask::TakeInAndRecurse {
                                table: referrer.table.clone(),
                                is_exc,
                                twin_referrers: twin_referrers.clone(),
                                twin_id,
                                kept_id,
                                next_depth: depth + 1,
                            });
                        }
                    }
                    sub_tasks.push(MoveRefTask::DeleteConflicts {
                        table: referrer.table.clone(),
                        matches,
                        from_id,
                        to_id,
                    });
                    index_tasks.push(sub_tasks);
                }

                for sub_tasks in index_tasks.into_iter().rev() {
                    for sub_task in sub_tasks.into_iter().rev() {
                        stack.push(sub_task);
                    }
                }
            }
            MoveRefTask::TakeInAndRecurse {
                table,
                is_exc,
                twin_referrers,
                twin_id,
                kept_id,
                next_depth,
            } => {
                if is_exc {
                    take_in_exception_twin(catalog, tx, migration, &table, twin_id, kept_id)
                        .await?;
                }
                if !twin_referrers.is_empty() {
                    stack.push(MoveRefTask::RunList {
                        referrers: twin_referrers,
                        from_id: twin_id,
                        to_id: kept_id,
                        depth: next_depth,
                    });
                }
            }
            MoveRefTask::DeleteConflicts {
                table,
                matches,
                from_id,
                to_id,
            } => {
                let drop_sql =
                    format!("DELETE FROM {table} twin USING {table} kept WHERE {matches}");
                sqlx::query(sqlx::AssertSqlSafe(drop_sql.as_str()))
                    .bind(from_id)
                    .bind(to_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(|err| {
                        MigrationAttemptError::of_statement(migration, &drop_sql, err)
                    })?;
            }
            MoveRefTask::UpdateReferrer {
                referrer,
                from_id,
                to_id,
            } => {
                let update_sql = format!(
                    "UPDATE {t} SET {c} = $2 WHERE {c} = $1",
                    t = referrer.table,
                    c = referrer.column
                );
                sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()))
                    .bind(from_id)
                    .bind(to_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(|err| {
                        MigrationAttemptError::of_statement(migration, &update_sql, err)
                    })?;
            }
        }
    }
    Ok(())
}

async fn merge_duplicate_rows(
    conn: &mut PgConnection,
    migration: &str,
    spec: &DuplicateRowsSpec,
) -> Result<(), MigrationAttemptError> {
    let find_sql = format!(
        r#"SELECT "_id", "keptId"
             FROM (
               SELECT "_id", "createdAt",
                      first_value("_id") OVER (
                        PARTITION BY {key}
                        ORDER BY "createdAt" ASC, "_id" ASC
                      ) AS "keptId"
                 FROM "{table}"
                WHERE {held}
             ) grouped
            WHERE "_id" <> "keptId"
            ORDER BY "keptId", "createdAt" ASC, "_id" ASC"#,
        key = spec.key,
        table = spec.table,
        held = spec.held,
    );
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(find_sql.as_str()))
        .fetch_all(&mut *conn)
        .await
        .map_err(|err| MigrationAttemptError::of_statement(migration, &find_sql, err))?;

    if rows.is_empty() {
        return Ok(());
    }

    let mut groups: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
    for (dup_id, kept_id) in rows {
        groups.entry(kept_id).or_default().push(dup_id);
    }

    let quoted_table = format!("\"{}\"", spec.table);
    let mut catalog = DuplicateMergeCatalog::default();

    for (kept_id, dup_ids) in groups {
        let mut tx = conn.begin().await?;
        let mut referrers = catalog.get_referrers(&mut tx, &quoted_table).await?;
        referrers.extend(
            DuplicateMergeCatalog::get_columns_without_fk(&mut tx, spec.ids_without_fk).await?,
        );

        let mut member_ids = Vec::with_capacity(dup_ids.len() + 1);
        member_ids.push(kept_id);
        member_ids.extend_from_slice(&dup_ids);

        take_over_columns(
            &mut tx,
            migration,
            &TakeOverColumnsSpec {
                table: &quoted_table,
                kept_id,
                member_ids: &member_ids,
                latest_of: spec.latest_of,
                kept_or_first_of: spec.kept_or_first_of,
                taken_together: spec.taken_together,
                latest_by: spec.latest_by,
            },
        )
        .await?;

        for &dup_id in &dup_ids {
            move_references(
                &mut catalog,
                &mut tx,
                migration,
                referrers.clone(),
                dup_id,
                kept_id,
                0,
            )
            .await?;
        }

        let delete_sql = format!(r#"DELETE FROM {quoted_table} WHERE "_id" = ANY($1::uuid[])"#);
        sqlx::query(sqlx::AssertSqlSafe(delete_sql.as_str()))
            .bind(&dup_ids)
            .execute(&mut *tx)
            .await
            .map_err(|err| MigrationAttemptError::of_statement(migration, &delete_sql, err))?;

        tx.commit().await?;
    }

    Ok(())
}

/// Merges the rows that are one and builds the unique index, and does both again when a server
/// that still runs made another one in between.
async fn merge_duplicates_and_add_unique_index(
    conn: &mut PgConnection,
    migration: &str,
    spec: &DuplicateRowsSpec,
) -> Result<(), MigrationAttemptError> {
    for attempt in 1..=MAX_DUPLICATE_MERGE_ATTEMPTS {
        merge_duplicate_rows(conn, migration, spec).await?;
        match ensure_index_online(
            conn,
            migration,
            spec.index_name,
            spec.index_quoted,
            spec.index_sql,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(err) if err.is_unique_violation && attempt < MAX_DUPLICATE_MERGE_ATTEMPTS => {
                tracing::warn!(
                    table = spec.table,
                    attempt = attempt + 1,
                    max_attempts = MAX_DUPLICATE_MERGE_ATTEMPTS,
                    "duplicate row created while building unique index; merging again"
                );
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// `MergeDuplicateHostsAndAddUniqueHostIdentifier1806700000000`.
pub(crate) async fn merge_duplicate_hosts_and_add_unique_host_identifier(
    conn: &mut PgConnection,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    for spec in HOST_MERGE_SPECS {
        merge_duplicates_and_add_unique_index(conn, migration, spec).await?;
    }
    Ok(())
}

/// `MergeDuplicateMetricTypesAndAddUniqueName1809188870000`.
pub(crate) async fn merge_duplicate_metric_types_and_add_unique_name(
    conn: &mut PgConnection,
    migration: &str,
) -> Result<(), MigrationAttemptError> {
    merge_duplicates_and_add_unique_index(conn, migration, &METRIC_TYPES).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn exception_twin_triage_error_class_and_take_in_match_ts(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let t1 = Utc
            .with_ymd_and_hms(2026, 1, 1, 10, 0, 0)
            .single()
            .ok_or("t1")?;
        let t2 = Utc
            .with_ymd_and_hms(2026, 1, 1, 11, 0, 0)
            .single()
            .ok_or("t2")?;
        let t3 = Utc
            .with_ymd_and_hms(2026, 1, 1, 12, 0, 0)
            .single()
            .ok_or("t3")?;

        // Stronger error class source wins; kept wins ties.
        let kept_cls = ExceptionErrorClass {
            error_class: Some("timeout".into()),
            error_class_source: Some("ai".into()),
        };
        let twin_cls = ExceptionErrorClass {
            error_class: Some("network".into()),
            error_class_source: Some("manual".into()),
        };
        assert_eq!(fold_twin_error_class(&kept_cls, &twin_cls), twin_cls);
        assert_eq!(fold_twin_error_class(&twin_cls, &kept_cls), twin_cls);

        // Resolved kept copy is reopened when twin was seen after resolution.
        let kept_triage = ExceptionCopyTriage {
            triage: ExceptionTriage {
                is_resolved: true,
                marked_as_resolved_at: Some(t2),
                marked_as_resolved_by_user_id: Some(Uuid::nil()),
                resolved_in_release_after: Some("1.0.0".into()),
                regressed_at: None,
            },
            last_seen_at: Some(t1),
            last_seen_in_release: Some("1.0.0".into()),
        };
        let twin_triage = ExceptionCopyTriage {
            triage: ExceptionTriage {
                is_resolved: false,
                marked_as_resolved_at: None,
                marked_as_resolved_by_user_id: None,
                resolved_in_release_after: None,
                regressed_at: None,
            },
            last_seen_at: Some(t3),
            last_seen_in_release: Some("1.1.0".into()),
        };
        let folded = fold_twin_triage(&kept_triage, &twin_triage);
        assert!(!folded.is_resolved);
        assert_eq!(folded.regressed_at, Some(t3));

        // Same release does NOT reopen a resolve-in-next-release exception.
        let twin_same_rel = ExceptionCopyTriage {
            last_seen_in_release: Some("1.0.0".into()),
            ..twin_triage.clone()
        };
        let stayed = fold_twin_triage(&kept_triage, &twin_same_rel);
        assert!(stayed.is_resolved);
        assert_eq!(stayed.marked_as_resolved_at, Some(t2));

        // take_in merges counts, earliest/latest timestamps & releases, and unhandled flag.
        let taken = take_in(
            &ExceptionTakeIn {
                occurance_count: 5,
                first_seen_at: Some(t2),
                first_seen_in_release: "1.1.0".into(),
                last_seen_at: Some(t2),
                last_seen_in_release: "1.1.0".into(),
                unhandled: false,
            },
            &ExceptionCounts {
                occurance_count: 3,
                first_seen_at: Some(t1),
                last_seen_at: Some(t3),
                first_seen_in_release: Some("1.0.0".into()),
                last_seen_in_release: Some("1.2.0".into()),
                unhandled: true,
            },
            3,
        );
        assert_eq!(taken.occurance_count, 8);
        assert_eq!(taken.first_seen_at, Some(t1));
        assert_eq!(taken.first_seen_in_release, "1.0.0");
        assert_eq!(taken.last_seen_at, Some(t3));
        assert_eq!(taken.last_seen_in_release, "1.2.0");
        assert!(taken.unhandled);
        Ok(())
    }
}
