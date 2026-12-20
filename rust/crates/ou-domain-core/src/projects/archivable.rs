//! ArchivableValueAPI generic usage routes.

use super::*;

// ============================================================================
// ArchivableValueAPI — Generic Usage Routes (`#14406` Finding 2)
// ============================================================================

pub(super) const ARCHIVABLE_VALUE_TABLES: &[(&str, &str)] = &[
    ("/incident-state", "IncidentState"),
    ("/incident-severity", "IncidentSeverity"),
    ("/alert-state", "AlertState"),
    ("/alert-severity", "AlertSeverity"),
    ("/monitor-status", "MonitorStatus"),
    ("/scheduled-maintenance-state", "ScheduledMaintenanceState"),
    ("/label", "Label"),
    ("/incident-role", "IncidentRole"),
    ("/incident-postmortem-status", "IncidentPostmortemStatus"),
    ("/security-case-status", "SecurityCaseStatus"),
    ("/security-case-priority", "SecurityCasePriority"),
];

pub(super) const ARCHIVABLE_USAGE_COUNT_CAP: i64 = 10_000;
pub(super) const ARCHIVABLE_VALUES_USAGE_MAX_IDS: usize = 100;

pub(super) const SETTINGS_TABLE_SUFFIXES: &[&str] = &[
    "Rule",
    "Template",
    "Setting",
    "Measurement",
    "Feed",
    "Connection",
    "Permission",
];

pub(super) const SETTINGS_REFERENCES: &[(&str, &str)] = &[
    ("Project", "incidentInvestigationMinimumSeverity"),
    ("Project", "alertInvestigationMinimumSeverity"),
    ("StatusPage", "downtimeMonitorStatuses"),
    ("ServiceLevelObjective", "downtimeMonitorStatuses"),
    ("ServiceLevelObjective", "monitorLabels"),
    ("Monitor", "suppressAlertsWhenParentMonitorStatuses"),
    ("NetworkSite", "alertSeverity"),
    ("SecurityPlaybook", "minimumSecurityCasePriority"),
    ("HostCollectorConfig", "labels"),
];

pub(super) struct JsonUsageSpec {
    pub(super) table_name: &'static str,
    pub(super) column: &'static str,
    pub(super) value_tables: &'static [&'static str],
    pub(super) title: &'static str,
    pub(super) singular_title: &'static str,
}

pub(super) const JSON_USAGE_COLUMNS: &[JsonUsageSpec] = &[
    JsonUsageSpec {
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
    JsonUsageSpec {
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
    JsonUsageSpec {
        table_name: "IncidentGroupingRule",
        column: "episodeMemberRoleAssignments",
        value_tables: &["IncidentRole"],
        title: "Incident Grouping Rules",
        singular_title: "Incident Grouping Rule",
    },
    JsonUsageSpec {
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
    JsonUsageSpec {
        table_name: "SecurityPlaybook",
        column: "steps",
        value_tables: &["SecurityCasePriority", "SecurityCaseStatus"],
        title: "Security Playbooks",
        singular_title: "Security Playbook",
    },
];

/// Mounts `GET|POST /<model>/{id}/usage` and `POST /<model>/usage` for all 11
/// archivable value tables (`packages/Common/Server/API/ArchivableValueAPI.ts`).
pub fn archivable_usage_routes() -> Router<Arc<CoreDomainState>> {
    let mut router = Router::new();
    for &(api_path, table_name) in ARCHIVABLE_VALUE_TABLES {
        let single_path = format!("{api_path}/{{id}}/usage");
        let bulk_path = format!("{api_path}/usage");
        router = router
            .route(
                &single_path,
                get(
                    move |State(st): State<Arc<CoreDomainState>>,
                          Path(id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        archivable_single_usage(st, table_name, id, headers, qp).await
                    },
                )
                .post(
                    move |State(st): State<Arc<CoreDomainState>>,
                          Path(id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        archivable_single_usage(st, table_name, id, headers, qp).await
                    },
                ),
            )
            .route(
                &bulk_path,
                post(
                    move |State(st): State<Arc<CoreDomainState>>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        archivable_bulk_usage(st, table_name, headers, qp, body).await
                    },
                ),
            );
    }
    router
}

pub(super) fn check_may_manage_archivable_value(
    props: &ou_db_pg::InteractionProps,
    project_id: &str,
    table_name: &str,
) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let Some(table) = ou_schema_ir::find_pg_table(table_name) else {
        return Err(DomainError::Internal(format!(
            "Unknown archivable value table {table_name}"
        )));
    };
    let can_update = holds_any_of(props, project_id, table.update_permissions());
    let can_delete = holds_any_of(props, project_id, table.delete_permissions());
    if can_update || can_delete {
        Ok(())
    } else {
        Err(DomainError::NotAuthorized(format!(
            "You do not have permission to manage {} in this project.",
            table.plural_name
        )))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum UsageDeleteEffect {
    Refused,
    Deleted,
    Cleared,
    RemovedFromList,
    LeftDangling,
}

impl UsageDeleteEffect {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Refused => "Refused",
            Self::Deleted => "Deleted",
            Self::Cleared => "Cleared",
            Self::RemovedFromList => "RemovedFromList",
            Self::LeftDangling => "LeftDangling",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum UsageKind {
    Records,
    Settings,
    Personal,
}

impl UsageKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Records => "Records",
            Self::Settings => "Settings",
            Self::Personal => "Personal",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum UsageSourceQuery {
    DirectFk {
        record_table: &'static str,
        fk_column: String,
        project_column: Option<&'static str>,
        has_deleted_at: bool,
        person_column: Option<&'static str>,
    },
    ManyToMany {
        record_table: &'static str,
        join_table: &'static str,
        join_record_col: String,
        join_value_col: String,
        project_column: Option<&'static str>,
        has_deleted_at: bool,
        person_column: Option<&'static str>,
    },
    JsonColumn {
        record_table: &'static str,
        json_column: &'static str,
        project_column: Option<&'static str>,
        has_deleted_at: bool,
    },
}

#[derive(Debug, Clone)]
pub(super) struct UsageSource {
    pub(super) record_table: &'static str,
    pub(super) title: &'static str,
    pub(super) singular_title: &'static str,
    pub(super) effect: UsageDeleteEffect,
    pub(super) kind: UsageKind,
    pub(super) is_list: bool,
    pub(super) is_personal: bool,
    pub(super) query: UsageSourceQuery,
}

pub(super) fn is_settings_reference(table_name: &str, property_name: &str) -> bool {
    SETTINGS_TABLE_SUFFIXES
        .iter()
        .any(|suffix| table_name.ends_with(suffix))
        || SETTINGS_REFERENCES
            .iter()
            .any(|&(t, p)| t == table_name && p == property_name)
}

pub(super) fn effect_of_on_delete(on_delete: Option<&str>) -> UsageDeleteEffect {
    match on_delete.map(|s| s.trim().to_ascii_uppercase()).as_deref() {
        Some("CASCADE") => UsageDeleteEffect::Deleted,
        Some("SET NULL") | Some("SET DEFAULT") => UsageDeleteEffect::Cleared,
        _ => UsageDeleteEffect::Refused,
    }
}

pub(super) fn project_column_of(table: &ou_schema_ir::PgTableDescriptor) -> Option<&'static str> {
    if let Some(tc) = table.tenant_column {
        if table.columns().iter().any(|c| c.name == tc) {
            return Some(tc);
        }
    }
    if table.columns().iter().any(|c| c.name == "projectId") {
        return Some("projectId");
    }
    None
}

pub(super) fn person_column_of(table: &ou_schema_ir::PgTableDescriptor) -> Option<&'static str> {
    let col = ou_db_pg::metadata::current_user_column(table.table_name)?;
    let has_col = table.columns().iter().any(|c| c.name == col);
    let has_project = table.columns().iter().any(|c| c.name == "projectId");
    if has_col && has_project {
        Some(col)
    } else {
        None
    }
}

pub(super) fn collect_archivable_usage_sources(value_table: &str) -> Vec<UsageSource> {
    let mut sources: Vec<UsageSource> = Vec::new();
    for table in ou_schema_ir::pg_tables() {
        if table.table_name == value_table {
            continue;
        }
        let project_column = project_column_of(table);
        let has_deleted_at = table.columns().iter().any(|c| c.name == "deletedAt");
        let person_column = person_column_of(table);
        let title = if table.plural_name.is_empty() {
            table.table_name
        } else {
            table.plural_name
        };
        let singular_title = if table.singular_name.is_empty() {
            table.table_name
        } else {
            table.singular_name
        };

        for rel in table.relations() {
            if rel.target_table != value_table {
                continue;
            }
            let kind = if person_column.is_some() {
                UsageKind::Personal
            } else if is_settings_reference(table.table_name, rel.property_name) {
                UsageKind::Settings
            } else {
                UsageKind::Records
            };
            if rel.relation_type == "many-to-many" {
                let Some(join_table) = rel.join_table else {
                    continue;
                };
                let (join_record_col, join_value_col) =
                    ou_db_pg::metadata::join_table_columns(table, rel);
                sources.push(UsageSource {
                    record_table: table.table_name,
                    title,
                    singular_title,
                    effect: UsageDeleteEffect::RemovedFromList,
                    kind,
                    is_list: true,
                    is_personal: person_column.is_some(),
                    query: UsageSourceQuery::ManyToMany {
                        record_table: table.table_name,
                        join_table,
                        join_record_col,
                        join_value_col,
                        project_column,
                        has_deleted_at,
                        person_column,
                    },
                });
            } else if rel.relation_type == "many-to-one" {
                let fk_col = rel
                    .join_column
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("{}Id", rel.property_name));
                if !table.columns().iter().any(|c| c.name == fk_col) {
                    continue;
                }
                sources.push(UsageSource {
                    record_table: table.table_name,
                    title,
                    singular_title,
                    effect: effect_of_on_delete(rel.on_delete),
                    kind,
                    is_list: false,
                    is_personal: person_column.is_some(),
                    query: UsageSourceQuery::DirectFk {
                        record_table: table.table_name,
                        fk_column: fk_col,
                        project_column,
                        has_deleted_at,
                        person_column,
                    },
                });
            }
        }
    }

    for spec in JSON_USAGE_COLUMNS {
        if !spec.value_tables.contains(&value_table) {
            continue;
        }
        let Some(table) = ou_schema_ir::find_pg_table(spec.table_name) else {
            continue;
        };
        if !table.columns().iter().any(|c| c.name == spec.column) {
            continue;
        }
        sources.push(UsageSource {
            record_table: spec.table_name,
            title: spec.title,
            singular_title: spec.singular_title,
            effect: UsageDeleteEffect::LeftDangling,
            kind: UsageKind::Settings,
            is_list: false,
            is_personal: false,
            query: UsageSourceQuery::JsonColumn {
                record_table: spec.table_name,
                json_column: spec.column,
                project_column: project_column_of(table),
                has_deleted_at: table.columns().iter().any(|c| c.name == "deletedAt"),
            },
        });
    }

    sources
}

pub(super) fn build_record_conditions_sql(
    project_column: Option<&str>,
    has_deleted_at: bool,
    person_column: Option<&str>,
) -> Vec<String> {
    let mut conds = Vec::new();
    if let Some(pcol) = project_column {
        conds.push(format!(r#""record"."{pcol}" = $2"#));
    }
    if has_deleted_at {
        conds.push(r#""record"."deletedAt" IS NULL"#.to_string());
    }
    if let Some(ucol) = person_column {
        conds.push(format!(
            r#"EXISTS (SELECT 1 FROM "TeamMember" AS "tm" WHERE "tm"."projectId" = $2 AND "tm"."userId" = "record"."{ucol}" AND "tm"."hasAcceptedInvitation" = true AND "tm"."deletedAt" IS NULL)"#
        ));
    }
    conds
}

pub(super) fn source_select_sql(source: &UsageSource) -> String {
    match &source.query {
        UsageSourceQuery::DirectFk {
            record_table,
            fk_column,
            project_column,
            has_deleted_at,
            person_column,
        } => {
            let counted = person_column.unwrap_or("_id");
            let mut conds = vec![format!(r#""record"."{fk_column}" = ANY($1::uuid[])"#)];
            conds.extend(build_record_conditions_sql(
                *project_column,
                *has_deleted_at,
                *person_column,
            ));
            format!(
                r#"SELECT "record"."{counted}" AS "countedId" FROM "{record_table}" AS "record" WHERE {}"#,
                conds.join(" AND ")
            )
        }
        UsageSourceQuery::ManyToMany {
            record_table,
            join_table,
            join_record_col,
            join_value_col,
            project_column,
            has_deleted_at,
            person_column,
        } => {
            let counted = person_column.unwrap_or("_id");
            let mut conds = vec![format!(r#""join"."{join_value_col}" = ANY($1::uuid[])"#)];
            conds.extend(build_record_conditions_sql(
                *project_column,
                *has_deleted_at,
                *person_column,
            ));
            format!(
                r#"SELECT "record"."{counted}" AS "countedId" FROM "{join_table}" AS "join" INNER JOIN "{record_table}" AS "record" ON "record"."_id" = "join"."{join_record_col}" WHERE {}"#,
                conds.join(" AND ")
            )
        }
        UsageSourceQuery::JsonColumn {
            record_table,
            json_column,
            project_column,
            has_deleted_at,
        } => {
            let mut conds = vec![format!(
                r#""record"."{json_column}" IS NOT NULL AND "record"."{json_column}"::text LIKE ANY($3::text[])"#
            )];
            conds.extend(build_record_conditions_sql(
                *project_column,
                *has_deleted_at,
                None,
            ));
            format!(
                r#"SELECT "record"."_id" AS "countedId" FROM "{record_table}" AS "record" WHERE {}"#,
                conds.join(" AND ")
            )
        }
    }
}

pub(super) async fn count_distinct_usage(
    pool: &sqlx::PgPool,
    sources: &[&UsageSource],
    value_ids: &[Uuid],
    project_id: Uuid,
    patterns: &[String],
) -> Result<i64, DomainError> {
    if sources.is_empty() || value_ids.is_empty() {
        return Ok(0);
    }
    let is_personal = sources.iter().any(|s| s.is_personal);
    let rows_per_record: usize = sources
        .iter()
        .map(|s| if s.is_list { value_ids.len() } else { 1 })
        .sum();
    let selects: Vec<String> = sources.iter().map(|s| source_select_sql(s)).collect();
    let cap_plus_one = ARCHIVABLE_USAGE_COUNT_CAP + 1;

    let sql = if !is_personal && rows_per_record == 1 {
        format!(
            r#"SELECT COUNT(*)::bigint AS "count" FROM ({} LIMIT {cap_plus_one}) AS "uses""#,
            selects[0]
        )
    } else {
        let union = selects.join(" UNION ALL ");
        let bounded = if is_personal {
            union
        } else {
            let inner_limit =
                cap_plus_one.saturating_mul(i64::try_from(rows_per_record).unwrap_or(1));
            format!("{union} LIMIT {inner_limit}")
        };
        format!(
            r#"SELECT COUNT(*)::bigint AS "count" FROM (SELECT DISTINCT "countedId" FROM ({bounded}) AS "rows" LIMIT {cap_plus_one}) AS "uses""#
        )
    };

    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(value_ids)
        .bind(project_id)
        .bind(patterns)
        .fetch_one(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    Ok(count)
}

pub(super) async fn count_archivable_uses(
    pool: &sqlx::PgPool,
    value_table: &str,
    value_ids: &[Uuid],
    project_id: Uuid,
    effects_filter: Option<&[UsageDeleteEffect]>,
) -> Result<Vec<Value>, DomainError> {
    if value_ids.is_empty() {
        return Ok(Vec::new());
    }
    let all_sources = collect_archivable_usage_sources(value_table);
    let patterns: Vec<String> = value_ids
        .iter()
        .map(|id| format!("%{}%", id.to_string().to_ascii_lowercase()))
        .collect();

    // Group sources by (record_table, kind, effect) in deterministic order.
    let mut group_order: Vec<(&'static str, UsageKind, UsageDeleteEffect)> = Vec::new();
    let mut grouped: HashMap<(&'static str, UsageKind, UsageDeleteEffect), Vec<&UsageSource>> =
        HashMap::new();
    for src in &all_sources {
        if let Some(allowed) = effects_filter {
            if !allowed.contains(&src.effect) {
                continue;
            }
        }
        let key = (src.record_table, src.kind, src.effect);
        if !grouped.contains_key(&key) {
            group_order.push(key);
        }
        grouped.entry(key).or_default().push(src);
    }

    struct RawItem {
        table_name: &'static str,
        title: &'static str,
        singular_title: &'static str,
        count: i64,
        is_count_capped: bool,
        total_count: Option<i64>,
        is_total_count_capped: bool,
        effect: UsageDeleteEffect,
        kind: UsageKind,
    }

    let mut raw_items: Vec<RawItem> = Vec::new();
    for key in group_order {
        let Some(srcs) = grouped.get(&key) else {
            continue;
        };
        let raw_count = count_distinct_usage(pool, srcs, value_ids, project_id, &patterns).await?;
        if raw_count <= 0 {
            continue;
        }
        let first = srcs[0];
        raw_items.push(RawItem {
            table_name: first.record_table,
            title: first.title,
            singular_title: first.singular_title,
            count: raw_count.min(ARCHIVABLE_USAGE_COUNT_CAP),
            is_count_capped: raw_count > ARCHIVABLE_USAGE_COUNT_CAP,
            total_count: None,
            is_total_count_capped: false,
            effect: first.effect,
            kind: first.kind,
        });
    }

    // Compute combined totalCount when a (table, kind) appears with >= 2 effects.
    let mut table_kind_counts: HashMap<(&'static str, UsageKind), usize> = HashMap::new();
    for item in &raw_items {
        *table_kind_counts
            .entry((item.table_name, item.kind))
            .or_insert(0) += 1;
    }
    for ((table_name, kind), n) in table_kind_counts {
        if n < 2 {
            continue;
        }
        let combined_sources: Vec<&UsageSource> = all_sources
            .iter()
            .filter(|s| {
                s.record_table == table_name
                    && s.kind == kind
                    && effects_filter.is_none_or(|allowed| allowed.contains(&s.effect))
            })
            .collect();
        let total =
            count_distinct_usage(pool, &combined_sources, value_ids, project_id, &patterns).await?;
        for item in &mut raw_items {
            if item.table_name == table_name && item.kind == kind {
                item.total_count = Some(total.min(ARCHIVABLE_USAGE_COUNT_CAP).max(item.count));
                item.is_total_count_capped = total > ARCHIVABLE_USAGE_COUNT_CAP;
            }
        }
    }

    Ok(raw_items
        .into_iter()
        .map(|item| {
            let mut obj = Map::new();
            obj.insert("tableName".to_string(), json!(item.table_name));
            obj.insert("title".to_string(), json!(item.title));
            obj.insert("singularTitle".to_string(), json!(item.singular_title));
            obj.insert("count".to_string(), json!(item.count));
            obj.insert("isCountCapped".to_string(), json!(item.is_count_capped));
            obj.insert("effect".to_string(), json!(item.effect.as_str()));
            obj.insert("kind".to_string(), json!(item.kind.as_str()));
            if let Some(tc) = item.total_count {
                obj.insert("totalCount".to_string(), json!(tc));
                obj.insert(
                    "isTotalCountCapped".to_string(),
                    json!(item.is_total_count_capped),
                );
            }
            Value::Object(obj)
        })
        .collect())
}

pub(super) async fn get_refused_archivable_value_ids(
    pool: &sqlx::PgPool,
    value_table: &str,
    value_ids: &[Uuid],
    project_id: Uuid,
) -> Result<Vec<Uuid>, DomainError> {
    if value_ids.is_empty() {
        return Ok(Vec::new());
    }
    let all_sources = collect_archivable_usage_sources(value_table);
    let mut refused_set: HashSet<Uuid> = HashSet::new();
    for src in &all_sources {
        if src.effect != UsageDeleteEffect::Refused || src.is_list {
            continue;
        }
        if let UsageSourceQuery::DirectFk {
            record_table,
            fk_column,
            project_column,
            has_deleted_at,
            person_column,
        } = &src.query
        {
            let mut conds = vec![format!(r#""record"."{fk_column}" = "asked"."valueId""#)];
            conds.extend(build_record_conditions_sql(
                *project_column,
                *has_deleted_at,
                *person_column,
            ));
            let sql = format!(
                r#"SELECT "asked"."valueId" AS "valueId"
                   FROM unnest($1::uuid[]) AS "asked"("valueId")
                   WHERE EXISTS (SELECT 1 FROM "{record_table}" AS "record" WHERE {})"#,
                conds.join(" AND ")
            );
            let matched: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .bind(value_ids)
                .bind(project_id)
                .fetch_all(pool)
                .await
                .map_err(|e| DomainError::Internal(e.to_string()))?;
            for id in matched {
                refused_set.insert(id);
            }
        }
    }
    Ok(value_ids
        .iter()
        .copied()
        .filter(|id| refused_set.contains(id))
        .collect())
}

pub(super) async fn archivable_single_usage(
    state: Arc<CoreDomainState>,
    table_name: &'static str,
    id_raw: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Response, DomainError> {
    let value_id_str = parse_uuid(&id_raw, "Invalid value ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    check_may_manage_archivable_value(&props, &project_id, table_name)?;

    let singular = ou_schema_ir::find_pg_table(table_name)
        .map(|t| t.singular_name)
        .filter(|s| !s.is_empty())
        .unwrap_or("Value");

    let Some(pool) = state.store.pg_pool() else {
        return Ok(no_cache_json(json!({ "usage": [] })));
    };
    let (val_uuid, pid_uuid) = (
        Uuid::parse_str(&value_id_str)
            .map_err(|_| DomainError::BadData("Invalid value ID.".to_string()))?,
        Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?,
    );
    let exists: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{table_name}" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#
    )))
    .bind(val_uuid)
    .bind(pid_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if exists.is_none() {
        return Err(DomainError::NotFound(format!("{singular} not found.")));
    }

    let usage = count_archivable_uses(pool, table_name, &[val_uuid], pid_uuid, None).await?;
    Ok(no_cache_json(json!({ "usage": usage })))
}

pub(super) async fn archivable_bulk_usage(
    state: Arc<CoreDomainState>,
    table_name: &'static str,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let purpose_delete = payload.get("purpose").and_then(Value::as_str) == Some("Delete");
    let raw_ids = payload
        .get("ids")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| DomainError::BadData("ids should be a list of value ids.".to_string()))?;
    if raw_ids.len() > ARCHIVABLE_VALUES_USAGE_MAX_IDS {
        return Err(DomainError::BadData(format!(
            "Ask about at most {ARCHIVABLE_VALUES_USAGE_MAX_IDS} values at once."
        )));
    }
    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut asked_uuids: Vec<Uuid> = Vec::new();
    for entry in raw_ids {
        let Some(s) = entry.as_str() else {
            return Err(DomainError::BadData(
                "ids should be a list of value ids.".to_string(),
            ));
        };
        let parsed_str = parse_uuid(s, "ids should be a list of value ids.")?;
        let u = Uuid::parse_str(&parsed_str)
            .map_err(|_| DomainError::BadData("ids should be a list of value ids.".to_string()))?;
        if seen.insert(u) {
            asked_uuids.push(u);
        }
    }

    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload)).await?;
    let project_id = assert_tenant_scoped(&props)?;
    check_may_manage_archivable_value(&props, &project_id, table_name)?;

    let plural = ou_schema_ir::find_pg_table(table_name)
        .map(|t| t.plural_name)
        .filter(|s| !s.is_empty())
        .unwrap_or("Values");

    let Some(pool) = state.store.pg_pool() else {
        return Ok(no_cache_json(json!({
            "usage": [],
            "refusedValueIds": [],
            "refusedUsage": [],
        })));
    };
    let pid_uuid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;

    let existing_rows: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{table_name}" WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(&asked_uuids)
    .bind(pid_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if existing_rows.is_empty() {
        return Err(DomainError::NotFound(format!("{plural} not found.")));
    }
    let existing_set: HashSet<Uuid> = existing_rows.into_iter().collect();
    let value_ids: Vec<Uuid> = asked_uuids
        .into_iter()
        .filter(|u| existing_set.contains(u))
        .collect();

    if !purpose_delete {
        let usage = count_archivable_uses(pool, table_name, &value_ids, pid_uuid, None).await?;
        return Ok(no_cache_json(json!({
            "usage": usage,
            "refusedValueIds": [],
            "refusedUsage": [],
        })));
    }

    let refused_ids =
        get_refused_archivable_value_ids(pool, table_name, &value_ids, pid_uuid).await?;
    let refused_set: HashSet<Uuid> = refused_ids.iter().copied().collect();
    let deletable_ids: Vec<Uuid> = value_ids
        .iter()
        .copied()
        .filter(|u| !refused_set.contains(u))
        .collect();

    let usage = if deletable_ids.is_empty() {
        Vec::new()
    } else {
        count_archivable_uses(pool, table_name, &deletable_ids, pid_uuid, None).await?
    };
    let refused_usage = if refused_ids.is_empty() {
        Vec::new()
    } else {
        count_archivable_uses(
            pool,
            table_name,
            &refused_ids,
            pid_uuid,
            Some(&[UsageDeleteEffect::Refused]),
        )
        .await?
    };
    let refused_id_strings: Vec<String> = refused_ids
        .into_iter()
        .map(|u| u.to_string().to_ascii_lowercase())
        .collect();

    Ok(no_cache_json(json!({
        "usage": usage,
        "refusedValueIds": refused_id_strings,
        "refusedUsage": refused_usage,
    })))
}
