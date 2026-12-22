//! Archivable value usage counting (`ArchivableValueAPI` / `ArchivableValueUsage.ts`).
//!
//! Answers `POST|GET /<value>/:id/usage` and `POST /<value>/usage` for all 11 archivable
//! value models (`IncidentState`, `IncidentSeverity`, `AlertState`, `AlertSeverity`,
//! `MonitorStatus`, `ScheduledMaintenanceState`, `Label`, `IncidentRole`,
//! `IncidentPostmortemStatus`, `SecurityCaseStatus`, `SecurityCasePriority`).

use std::collections::{BTreeMap, HashSet};

use ou_db_pg::metadata::{current_user_column, find_column, join_table_columns};
use ou_db_pg::{quote_ident, quote_table_ident, DbError};
use ou_schema_ir::{pg_tables, PgTableDescriptor};
use serde::Serialize;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Maximum per-table usage count before marking `isCountCapped = true` (`USAGE_COUNT_CAP`).
pub const USAGE_COUNT_CAP: u64 = 10_000;

/// All 11 archivable value tables (`ARCHIVABLE_VALUES`).
pub const ARCHIVABLE_VALUE_TABLES: &[&str] = &[
    "IncidentState",
    "IncidentSeverity",
    "AlertState",
    "AlertSeverity",
    "MonitorStatus",
    "ScheduledMaintenanceState",
    "Label",
    "IncidentRole",
    "IncidentPostmortemStatus",
    "SecurityCaseStatus",
    "SecurityCasePriority",
];

/// Returns `true` when `table_name` is one of the 11 archivable value tables.
pub fn is_archivable_value_table(table_name: &str) -> bool {
    ARCHIVABLE_VALUE_TABLES.contains(&table_name)
}

/// What deleting an archivable value does to records referencing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum ArchivableValueDeleteEffect {
    /// Foreign key without CASCADE/SET NULL: delete is refused while rows exist.
    Refused,
    /// `ON DELETE CASCADE`: referencing rows are deleted with it.
    Deleted,
    /// `ON DELETE SET NULL`: column is cleared on referencing rows.
    Cleared,
    /// M2M join row: value is removed from the referencing list.
    RemovedFromList,
    /// Unconstrained UUID inside a JSONB column: left dangling.
    LeftDangling,
}

/// Kind of record using an archivable value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum ArchivableValueUsageKind {
    /// Operational records (incidents, monitors, timelines).
    Records,
    /// Project-level rules/templates/settings.
    Settings,
    /// Per-user settings in the project (counted by distinct user).
    Personal,
}

/// One usage summary row matching `ArchivableValueUsageItem` in TypeScript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivableValueUsageItem {
    /// Table name of the referencing records.
    pub table_name: String,
    /// Plural display name.
    pub title: String,
    /// Singular display name.
    pub singular_title: String,
    /// Count of referencing records (or distinct users for `Personal`), capped at `USAGE_COUNT_CAP`.
    pub count: u64,
    /// Whether `count` hit `USAGE_COUNT_CAP`.
    pub is_count_capped: bool,
    /// Combined count across all effects for the same `(table_name, kind)`, when > 1 effect exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_count: Option<u64>,
    /// Whether `total_count` hit `USAGE_COUNT_CAP`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_total_count_capped: Option<bool>,
    /// Delete effect on these referencing records.
    pub effect: ArchivableValueDeleteEffect,
    /// Usage kind.
    pub kind: ArchivableValueUsageKind,
}

/// Bulk usage answer for `POST /<value>/usage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivableValuesUsage {
    /// Usage summary for Archive (all asked values) or Delete (deletable values).
    pub usage: Vec<ArchivableValueUsageItem>,
    /// Value IDs that cannot be deleted because `Refused` records still reference them.
    pub refused_value_ids: Vec<String>,
    /// `Refused` usage rows explaining why `refused_value_ids` cannot be deleted.
    pub refused_usage: Vec<ArchivableValueUsageItem>,
}

const SETTINGS_TABLE_SUFFIXES: &[&str] = &[
    "Rule",
    "Template",
    "Setting",
    "Measurement",
    "Feed",
    "Connection",
    "Permission",
];

const SETTINGS_REFERENCES: &[&str] = &[
    "Project.incidentInvestigationMinimumSeverity",
    "Project.alertInvestigationMinimumSeverity",
    "StatusPage.downtimeMonitorStatuses",
    "ServiceLevelObjective.downtimeMonitorStatuses",
    "ServiceLevelObjective.monitorLabels",
    "Monitor.suppressAlertsWhenParentMonitorStatuses",
    "NetworkSite.alertSeverity",
    "SecurityPlaybook.minimumSecurityCasePriority",
    "HostCollectorConfig.labels",
];

struct JsonUsageColumn {
    table_name: &'static str,
    column: &'static str,
    value_tables: &'static [&'static str],
    title: &'static str,
    singular_title: &'static str,
}

const JSON_USAGE_COLUMNS: &[JsonUsageColumn] = &[
    JsonUsageColumn {
        table_name: "Monitor",
        column: "monitorSteps",
        value_tables: &[
            "MonitorStatus",
            "IncidentSeverity",
            "AlertSeverity",
            "Label",
            "IncidentRole",
        ],
        title: "Monitors",
        singular_title: "Monitor",
    },
    JsonUsageColumn {
        table_name: "MonitorTemplate",
        column: "monitorSteps",
        value_tables: &[
            "MonitorStatus",
            "IncidentSeverity",
            "AlertSeverity",
            "Label",
            "IncidentRole",
        ],
        title: "Monitor Templates",
        singular_title: "Monitor Template",
    },
    JsonUsageColumn {
        table_name: "IncidentGroupingRule",
        column: "episodeMemberRoleAssignments",
        value_tables: &["IncidentRole"],
        title: "Incident Grouping Rules",
        singular_title: "Incident Grouping Rule",
    },
    JsonUsageColumn {
        table_name: "Workflow",
        column: "graph",
        value_tables: &[
            "IncidentState",
            "IncidentSeverity",
            "AlertState",
            "AlertSeverity",
            "MonitorStatus",
            "ScheduledMaintenanceState",
            "Label",
            "IncidentRole",
        ],
        title: "Workflows",
        singular_title: "Workflow",
    },
    JsonUsageColumn {
        table_name: "SecurityPlaybook",
        column: "steps",
        value_tables: &["SecurityCasePriority", "SecurityCaseStatus"],
        title: "Security Playbooks",
        singular_title: "Security Playbook",
    },
];

fn is_settings_reference(record_table: &str, record_property: &str) -> bool {
    if SETTINGS_TABLE_SUFFIXES
        .iter()
        .any(|suffix| record_table.ends_with(suffix))
    {
        return true;
    }
    let key = format!("{record_table}.{record_property}");
    SETTINGS_REFERENCES.iter().any(|r| *r == key)
}

fn project_column_of(table: &PgTableDescriptor) -> Option<&'static str> {
    if let Some(tc) = table.tenant_column {
        if find_column(table, tc).is_some() {
            return Some(tc);
        }
    }
    if find_column(table, "projectId").is_some() {
        Some("projectId")
    } else {
        None
    }
}

fn person_column_of(table: &PgTableDescriptor) -> Option<&'static str> {
    find_column(table, "projectId")?;
    current_user_column(table.table_name).filter(|col| find_column(table, col).is_some())
}

fn effect_from_on_delete(on_delete: Option<&str>) -> ArchivableValueDeleteEffect {
    match on_delete.map(|s| s.trim().to_ascii_uppercase()).as_deref() {
        Some("CASCADE") => ArchivableValueDeleteEffect::Deleted,
        Some("SET NULL") => ArchivableValueDeleteEffect::Cleared,
        _ => ArchivableValueDeleteEffect::Refused,
    }
}

fn record_where_clause(
    alias: &str,
    project_col: Option<&str>,
    has_deleted_at: bool,
    person_col: Option<&str>,
    project_param: &str,
) -> Result<Vec<String>, DbError> {
    let mut conds = Vec::new();
    if let Some(pc) = project_col {
        let qpc = quote_ident(pc)?;
        conds.push(format!("{alias}.{qpc} = {project_param}"));
    }
    if has_deleted_at {
        conds.push(format!("{alias}.\"deletedAt\" IS NULL"));
    }
    if let Some(ucol) = person_col {
        let qu = quote_ident(ucol)?;
        conds.push(format!("{alias}.{qu} IS NOT NULL"));
        conds.push(format!(
            "EXISTS (SELECT 1 FROM \"TeamMember\" tm \
             WHERE tm.\"projectId\" = {project_param} \
               AND tm.\"userId\" = {alias}.{qu} \
               AND tm.\"deletedAt\" IS NULL)"
        ));
    }
    Ok(conds)
}

#[derive(Debug, Clone)]
struct UsageSource {
    record_table: &'static str,
    title: &'static str,
    singular_title: &'static str,
    effect: ArchivableValueDeleteEffect,
    kind: ArchivableValueUsageKind,
    /// SQL returning rows `(counted_id::text, value_id::text)` with `$1 = value_ids::uuid[]`,
    /// `$2 = project_id::uuid`, and optionally `$3 = json_patterns::text[]`.
    sql_pairs: String,
    uses_json_patterns: bool,
}

fn build_usage_sources(value_table: &str) -> Result<Vec<UsageSource>, DbError> {
    let mut sources = Vec::new();

    for table in pg_tables() {
        let project_col = project_column_of(table);
        let has_deleted_at = find_column(table, "deletedAt").is_some();
        let person_col = person_column_of(table);
        let title = if table.plural_name.is_empty() {
            table.table_name
        } else {
            table.plural_name
        };
        let singular_title = if table.singular_name.is_empty() {
            title
        } else {
            table.singular_name
        };

        for rel in table.relations() {
            if rel.target_table != value_table {
                continue;
            }
            let q_record = quote_table_ident(table.table_name)?;
            if rel.relation_type == "many-to-one" {
                let Some(join_col) = rel.join_column else {
                    continue;
                };
                if find_column(table, join_col).is_none() {
                    continue;
                }
                let q_fk = quote_ident(join_col)?;
                let kind = if person_col.is_some() {
                    ArchivableValueUsageKind::Personal
                } else if is_settings_reference(table.table_name, rel.property_name) {
                    ArchivableValueUsageKind::Settings
                } else {
                    ArchivableValueUsageKind::Records
                };
                let effect = effect_from_on_delete(rel.on_delete);
                let counted_expr = match person_col {
                    Some(ucol) => format!("r.{}::text", quote_ident(ucol)?),
                    None => "r.\"_id\"::text".to_string(),
                };
                let mut conds =
                    record_where_clause("r", project_col, has_deleted_at, person_col, "$2")?;
                conds.push(format!("r.{q_fk} = ANY($1::uuid[])"));
                let sql_pairs = format!(
                    "SELECT {counted_expr} AS counted_id, r.{q_fk}::text AS value_id \
                     FROM {q_record} r WHERE {}",
                    conds.join(" AND ")
                );
                sources.push(UsageSource {
                    record_table: table.table_name,
                    title,
                    singular_title,
                    effect,
                    kind,
                    sql_pairs,
                    uses_json_patterns: false,
                });
            } else if rel.relation_type == "many-to-many" {
                let Some(join_table) = rel.join_table else {
                    continue;
                };
                let (src_col, dst_col) = join_table_columns(table, rel);
                let q_join = quote_ident(join_table)?;
                let q_src = quote_ident(&src_col)?;
                let q_dst = quote_ident(&dst_col)?;
                let kind = if person_col.is_some() {
                    ArchivableValueUsageKind::Personal
                } else if is_settings_reference(table.table_name, rel.property_name) {
                    ArchivableValueUsageKind::Settings
                } else {
                    ArchivableValueUsageKind::Records
                };
                let counted_expr = match person_col {
                    Some(ucol) => format!("r.{}::text", quote_ident(ucol)?),
                    None => "r.\"_id\"::text".to_string(),
                };
                let mut conds =
                    record_where_clause("r", project_col, has_deleted_at, person_col, "$2")?;
                conds.push(format!("j.{q_dst} = ANY($1::uuid[])"));
                let sql_pairs = format!(
                    "SELECT {counted_expr} AS counted_id, j.{q_dst}::text AS value_id \
                     FROM {q_join} j JOIN {q_record} r ON r.\"_id\" = j.{q_src} WHERE {}",
                    conds.join(" AND ")
                );
                sources.push(UsageSource {
                    record_table: table.table_name,
                    title,
                    singular_title,
                    effect: ArchivableValueDeleteEffect::RemovedFromList,
                    kind,
                    sql_pairs,
                    uses_json_patterns: false,
                });
            }
        }
    }

    for jcol in JSON_USAGE_COLUMNS {
        if !jcol.value_tables.contains(&value_table) {
            continue;
        }
        let Some(table) = pg_tables().iter().find(|t| t.table_name == jcol.table_name) else {
            continue;
        };
        if find_column(table, jcol.column).is_none() {
            continue;
        }
        let project_col = project_column_of(table);
        let has_deleted_at = find_column(table, "deletedAt").is_some();
        let q_record = quote_table_ident(table.table_name)?;
        let q_col = quote_ident(jcol.column)?;
        let mut conds = record_where_clause("r", project_col, has_deleted_at, None, "$2")?;
        conds.push(format!("r.{q_col} IS NOT NULL"));
        conds.push(format!("r.{q_col}::text LIKE ANY($3::text[])"));
        let sql_pairs = format!(
            "SELECT r.\"_id\"::text AS counted_id, ''::text AS value_id \
             FROM {q_record} r WHERE {}",
            conds.join(" AND ")
        );
        sources.push(UsageSource {
            record_table: jcol.table_name,
            title: jcol.title,
            singular_title: jcol.singular_title,
            effect: ArchivableValueDeleteEffect::LeftDangling,
            kind: ArchivableValueUsageKind::Settings,
            sql_pairs,
            uses_json_patterns: true,
        });
    }

    Ok(sources)
}

async fn run_distinct_count(
    pool: &PgPool,
    subqueries: &[String],
    uses_json_patterns: bool,
    value_ids: &[Uuid],
    project_id: Uuid,
) -> Result<(u64, bool), DbError> {
    if subqueries.is_empty() || value_ids.is_empty() {
        return Ok((0, false));
    }
    let cap_plus_one = USAGE_COUNT_CAP + 1;
    let union_sql = subqueries.join(" UNION ");
    let sql = format!(
        "SELECT COUNT(*) AS cnt FROM (SELECT DISTINCT counted_id FROM ({union_sql}) u LIMIT {cap_plus_one}) limited"
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(value_ids)
        .bind(project_id);
    let patterns: Vec<String>;
    if uses_json_patterns {
        patterns = value_ids.iter().map(|id| format!("%{id}%")).collect();
        query = query.bind(&patterns);
    }
    let row = query
        .fetch_one(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
    let raw: i64 = row
        .try_get("cnt")
        .map_err(|e| DbError::Database(e.to_string()))?;
    let raw_u64 = u64::try_from(raw).unwrap_or(0);
    let capped = raw_u64 > USAGE_COUNT_CAP;
    Ok((raw_u64.min(USAGE_COUNT_CAP), capped))
}

async fn count_grouped_usage(
    pool: &PgPool,
    sources: &[UsageSource],
    value_ids: &[Uuid],
    project_id: Uuid,
) -> Result<Vec<ArchivableValueUsageItem>, DbError> {
    if value_ids.is_empty() {
        return Ok(Vec::new());
    }

    type GroupKey = (
        &'static str,
        ArchivableValueDeleteEffect,
        ArchivableValueUsageKind,
    );
    let mut groups: BTreeMap<GroupKey, (&'static str, &'static str, Vec<&UsageSource>)> =
        BTreeMap::new();
    for src in sources {
        groups
            .entry((src.record_table, src.effect, src.kind))
            .or_insert_with(|| (src.title, src.singular_title, Vec::new()))
            .2
            .push(src);
    }

    let mut items: Vec<ArchivableValueUsageItem> = Vec::new();
    let mut sources_by_table_kind: BTreeMap<
        (&'static str, ArchivableValueUsageKind),
        Vec<&UsageSource>,
    > = BTreeMap::new();

    for ((table_name, effect, kind), (title, singular_title, group_sources)) in groups {
        let subqueries: Vec<String> = group_sources.iter().map(|s| s.sql_pairs.clone()).collect();
        let uses_json = group_sources.iter().any(|s| s.uses_json_patterns);
        let (count, is_count_capped) =
            run_distinct_count(pool, &subqueries, uses_json, value_ids, project_id).await?;
        if count > 0 {
            sources_by_table_kind
                .entry((table_name, kind))
                .or_default()
                .extend(group_sources);
            items.push(ArchivableValueUsageItem {
                table_name: table_name.to_string(),
                title: title.to_string(),
                singular_title: singular_title.to_string(),
                count,
                is_count_capped,
                total_count: None,
                is_total_count_capped: None,
                effect,
                kind,
            });
        }
    }

    // When a (table_name, kind) appears with more than one effect, compute its combined totalCount.
    let mut effect_counts: BTreeMap<(String, ArchivableValueUsageKind), usize> = BTreeMap::new();
    for item in &items {
        *effect_counts
            .entry((item.table_name.clone(), item.kind))
            .or_insert(0) += 1;
    }
    for ((table_name, kind), table_sources) in sources_by_table_kind {
        if effect_counts
            .get(&(table_name.to_string(), kind))
            .copied()
            .unwrap_or(0)
            > 1
        {
            let subqueries: Vec<String> =
                table_sources.iter().map(|s| s.sql_pairs.clone()).collect();
            let uses_json = table_sources.iter().any(|s| s.uses_json_patterns);
            let (total, capped) =
                run_distinct_count(pool, &subqueries, uses_json, value_ids, project_id).await?;
            for item in &mut items {
                if item.table_name == table_name && item.kind == kind {
                    item.total_count = Some(total);
                    item.is_total_count_capped = Some(capped);
                }
            }
        }
    }

    items.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.effect.cmp(&b.effect))
    });
    Ok(items)
}

/// Counts all uses of a single archivable value `value_id` in `project_id`.
pub async fn count_single_usage(
    pool: &PgPool,
    value_table: &str,
    value_id: Uuid,
    project_id: Uuid,
) -> Result<Vec<ArchivableValueUsageItem>, DbError> {
    let sources = build_usage_sources(value_table)?;
    count_grouped_usage(pool, &sources, &[value_id], project_id).await
}

/// Counts bulk uses of `value_ids` in `project_id` for `purpose` (`"Archive"` or `"Delete"`).
pub async fn count_bulk_usage(
    pool: &PgPool,
    value_table: &str,
    value_ids: &[Uuid],
    project_id: Uuid,
    is_delete_purpose: bool,
) -> Result<ArchivableValuesUsage, DbError> {
    let sources = build_usage_sources(value_table)?;
    if !is_delete_purpose {
        let usage = count_grouped_usage(pool, &sources, value_ids, project_id).await?;
        return Ok(ArchivableValuesUsage {
            usage,
            refused_value_ids: Vec::new(),
            refused_usage: Vec::new(),
        });
    }

    let refused_sources: Vec<UsageSource> = sources
        .iter()
        .filter(|s| s.effect == ArchivableValueDeleteEffect::Refused)
        .cloned()
        .collect();

    let mut refused_id_set: HashSet<Uuid> = HashSet::new();
    for src in &refused_sources {
        let sql = format!("SELECT DISTINCT value_id FROM ({}) u", src.sql_pairs);
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(value_ids)
            .bind(project_id)
            .fetch_all(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        for row in rows {
            if let Ok(vid_str) = row.try_get::<String, _>("value_id") {
                if let Ok(vid) = Uuid::parse_str(&vid_str) {
                    refused_id_set.insert(vid);
                }
            }
        }
    }

    let refused_ids: Vec<Uuid> = value_ids
        .iter()
        .copied()
        .filter(|id| refused_id_set.contains(id))
        .collect();
    let deletable_ids: Vec<Uuid> = value_ids
        .iter()
        .copied()
        .filter(|id| !refused_id_set.contains(id))
        .collect();

    let refused_usage =
        count_grouped_usage(pool, &refused_sources, &refused_ids, project_id).await?;
    let usage = count_grouped_usage(pool, &sources, &deletable_ids, project_id).await?;

    Ok(ArchivableValuesUsage {
        usage,
        refused_value_ids: refused_ids.into_iter().map(|id| id.to_string()).collect(),
        refused_usage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_usage_sources_succeeds_for_every_archivable_value_table() -> Result<(), DbError> {
        for &table in ARCHIVABLE_VALUE_TABLES {
            let sources = build_usage_sources(table)?;
            assert!(
                !sources.is_empty(),
                "expected at least one usage source referencing {table}"
            );
        }
        Ok(())
    }
}
