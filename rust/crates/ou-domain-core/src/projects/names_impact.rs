//! Shared names, unique names, and project server impact routes.

use super::*;

// ============================================================================
// Wave 4G (#14411): Shared Names, Unique Names, Project Server Impact,
// Open Source Deployment check-in, and Used-By delete-impact routes
// ============================================================================

pub(super) const MAX_DUPLICATE_GROUPS_PER_KIND: usize = 50;
pub(super) const MAX_DUPLICATE_RECORDS_PER_GROUP: usize = 10;
pub(super) const MAX_CHECKED_NAME_LENGTH: usize = 1000;
pub(super) const USED_BY_PREVIEW_ROW_COUNT: usize = 3;
pub(super) const USED_BY_PAGE_SIZE: usize = 50;
pub(super) const USED_BY_MAX_PAGE_SIZE: usize = 100;
/// The most records one summary counts together: as many as Select All loads of a list
/// (`USED_BY_BULK_MAX_RECORDS`).
pub(super) const USED_BY_BULK_MAX_RECORDS: usize = 10_000;
const VISIBLE_READ_CHUNK_SIZE: usize = 1000;
pub(super) const USED_BY_TARGET_NOT_FOUND_MESSAGE: &str = "This record was not found in the project, or you may not read it. Check the link, or ask a Project Admin for access.";

pub(super) fn pg_service_for_read(state: &CoreDomainState, pool: &PgPool) -> Arc<PgService> {
    if let Some(svc) = state.records.as_ref() {
        return Arc::clone(svc);
    }
    let cfg = PgServiceConfig {
        rbac: RbacEngine::new().with_billing_enabled(state.config.billing_enabled),
        encryption_secret: state.config.encryption_secret.clone(),
        ..PgServiceConfig::without_key()
    };
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    ))
}

pub(super) fn is_read_refusal(err: &DbError) -> bool {
    matches!(
        err,
        DbError::NotAuthorized(_) | DbError::Forbidden(_) | DbError::PaymentRequired(_)
    )
}

fn check_table_read_permission(
    rbac: &RbacEngine,
    table: &'static PgTableDescriptor,
    props: &InteractionProps,
) -> Result<(), DbError> {
    rbac.check_query_permissions(
        table,
        &Map::new(),
        None,
        None,
        props,
        DatabaseRequestType::Read,
        None,
    )?;
    Ok(())
}

pub(super) fn extract_row_text(row: &PgRow, col: &str) -> String {
    match row.get(col) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(obj)) => obj
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

fn extract_row_timestamp(row: &PgRow, col: &str) -> Option<String> {
    match row.get(col) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Object(obj)) => obj
            .get("value")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        _ => None,
    }
}

pub(super) async fn read_visible_rows_by_ids(
    service: &PgService,
    table: &'static PgTableDescriptor,
    project_id: &str,
    ids: &[Uuid],
    select: &Map<String, Value>,
    caller_props: &InteractionProps,
) -> Result<HashMap<String, PgRow>, DbError> {
    let mut out = HashMap::new();
    for chunk in ids.chunks(VISIBLE_READ_CHUNK_SIZE) {
        if chunk.is_empty() {
            continue;
        }
        let id_values: Vec<Value> = chunk
            .iter()
            .map(|id| Value::String(id.to_string()))
            .collect();
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": id_values }),
        );
        let limit = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
        let found = service
            .find_by(
                table,
                query,
                Some(select),
                None,
                0,
                limit,
                caller_props,
                false,
            )
            .await?;
        for row in found.rows {
            if let Some(id_lower) = extract_row_uuid(row.get("_id")) {
                out.insert(id_lower, row);
            }
        }
    }
    Ok(out)
}

struct SharedNameEntry {
    uuid: Uuid,
    id_lower: String,
    created_at: String,
}

struct DuplicateRecordEntry {
    uuid: Uuid,
    id_lower: String,
    name: String,
    created_at: String,
    is_archived: bool,
}

/// `GET /shared-names/{kind}` (`SharedNamesAPI.ts`, #14411).
pub(super) async fn get_shared_names(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path(kind): Path<String>,
) -> Result<Response, DomainError> {
    let (table_name, name_col, leave_out_archived, include_created_at): (&str, &str, bool, bool) =
        match kind.as_str() {
            "team" => ("Team", "name", false, false),
            "label" => ("Label", "name", true, false),
            "on-call-policy" => ("OnCallDutyPolicy", "name", true, false),
            "on-call-schedule" => ("OnCallDutyPolicySchedule", "name", false, false),
            other => match unique_when_required_spec(other) {
                Some(spec) => (spec.table_name, spec.column, false, true),
                None => {
                    return Err(DomainError::NotFound(
                        "There is no list of records with names of their own by that name. Ask for team, label, on-call-policy or on-call-schedule, or for a kind a project can require unique names for by its table's name, such as Monitor."
                            .to_string(),
                    ));
                }
            },
        };

    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let Some(table_desc) = find_table(table_name) else {
        return Ok(no_cache_json(if include_created_at {
            json!({ "groups": [], "createdAt": {} })
        } else {
            json!({ "groups": [] })
        }));
    };
    let Some(pool) = state.store.pg_pool() else {
        let mut caller_props = props.clone();
        caller_props.tenant_id = Some(project_id.to_ascii_lowercase());
        let rbac = RbacEngine::new().with_billing_enabled(state.config.billing_enabled);
        check_table_read_permission(&rbac, table_desc, &caller_props)?;
        return Ok(no_cache_json(if include_created_at {
            json!({ "groups": [], "createdAt": {} })
        } else {
            json!({ "groups": [] })
        }));
    };
    let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
    let service = pg_service_for_read(&state, pool);
    check_table_read_permission(service.rbac(), table_desc, &caller_props)?;

    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
    let has_archived = find_column(table_desc, "isArchived").is_some();
    let tbl_sql =
        quote_table_ident(table_name).map_err(|e| DomainError::Internal(e.to_string()))?;
    let col_sql = quote_ident(name_col).map_err(|e| DomainError::Internal(e.to_string()))?;
    let archived_expr = if has_archived {
        r#"COALESCE("isArchived", false)"#
    } else {
        "false"
    };
    let archived_where = if leave_out_archived && has_archived {
        r#" AND COALESCE("isArchived", false) = false"#
    } else {
        ""
    };
    let sql = format!(
        r#"SELECT "_id", {col_sql}::text, "createdAt", {archived_expr}
           FROM {tbl_sql}
           WHERE "projectId" = $1 AND "deletedAt" IS NULL{archived_where}
           ORDER BY "createdAt" ASC, "_id" ASC"#
    );
    let rows: Vec<(Uuid, Option<String>, DateTime<Utc>, bool)> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut by_group: BTreeMap<(bool, String), Vec<SharedNameEntry>> = BTreeMap::new();
    for (id, raw_name, created_at, is_archived) in rows {
        let Some(name) = raw_name else { continue };
        let key = normalize_unique_name_key(&name);
        if key.is_empty() {
            continue;
        }
        let bucket = (include_created_at && is_archived, key);
        by_group.entry(bucket).or_default().push(SharedNameEntry {
            uuid: id,
            id_lower: id.to_string().to_ascii_lowercase(),
            created_at: created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        });
    }

    let candidate_ids: Vec<Uuid> = by_group
        .values()
        .filter(|entries| entries.len() >= 2)
        .flat_map(|entries| entries.iter().map(|entry| entry.uuid))
        .collect();
    if candidate_ids.is_empty() {
        return Ok(no_cache_json(if include_created_at {
            json!({ "groups": [], "createdAt": {} })
        } else {
            json!({ "groups": [] })
        }));
    }

    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    if include_created_at {
        select.insert("createdAt".to_string(), Value::Bool(true));
    }
    let readable = read_visible_rows_by_ids(
        &service,
        table_desc,
        &project_id,
        &candidate_ids,
        &select,
        &caller_props,
    )
    .await?;

    let min_visible_group_size = if include_created_at { 2 } else { 1 };
    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut created_at_map = Map::new();
    for entries in by_group.into_values() {
        if entries.len() < 2 {
            continue;
        }
        let visible_entries: Vec<(String, String)> = entries
            .into_iter()
            .filter_map(|entry| {
                let row = readable.get(&entry.id_lower)?;
                let created = extract_row_timestamp(row, "createdAt").unwrap_or(entry.created_at);
                Some((entry.id_lower, created))
            })
            .collect();
        if visible_entries.len() < min_visible_group_size {
            continue;
        }
        let mut ids = Vec::with_capacity(visible_entries.len());
        for (id, created) in visible_entries {
            if include_created_at {
                created_at_map.insert(id.clone(), Value::String(created));
            }
            ids.push(id);
        }
        groups.push(ids);
    }

    if include_created_at {
        Ok(no_cache_json(json!({
            "groups": groups,
            "createdAt": created_at_map,
        })))
    } else {
        Ok(no_cache_json(json!({ "groups": groups })))
    }
}

/// `GET /unique-names/check?tableName=...&name=...&exceptId=...` (`UniqueNamesAPI.ts`, #14411).
pub(super) async fn check_unique_name(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let table_name = qp
        .get("tableName")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let raw_name: String = qp
        .get("name")
        .map(|s| s.chars().take(MAX_CHECKED_NAME_LENGTH).collect())
        .unwrap_or_default();
    let except_id = qp
        .get("exceptId")
        .map(|s| s.trim())
        .and_then(|s| Uuid::parse_str(s).ok());

    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let (name_col, always_required): (&str, bool) = if let Some(spec) =
        unique_when_required_spec(&table_name)
    {
        (spec.column, false)
    } else if matches!(
        table_name.as_str(),
        "Team" | "OnCallDutyPolicy" | "OnCallDutyPolicySchedule"
    ) {
        // Held unique by hooks of their own (`UniqueNameInProject`).
        ("name", true)
    } else if let Some(ub) = unique_column_by_specs(&table_name)
        .find(|s| s.column == "name" && s.scope_columns == ["projectId"])
    {
        (ub.column, true)
    } else {
        return Err(DomainError::NotFound(
                "Names of that kind of record may repeat in a project, so there is nothing to check. Ask for a kind whose names are unique in a project, such as Monitor."
                    .to_string(),
            ));
    };

    let Some(table_desc) = find_table(&table_name) else {
        return Err(DomainError::NotFound(
            "Names of that kind of record may repeat in a project, so there is nothing to check. Ask for a kind whose names are unique in a project, such as Monitor."
                .to_string(),
        ));
    };

    let Some(pool) = state.store.pg_pool() else {
        let mut caller_props = props.clone();
        caller_props.tenant_id = Some(project_id.to_ascii_lowercase());
        let rbac = RbacEngine::new().with_billing_enabled(state.config.billing_enabled);
        check_table_read_permission(&rbac, table_desc, &caller_props)?;
        return Ok(no_cache_json(json!({
            "isRequired": always_required,
            "takenBy": null,
            "isTakenByUnreadable": false,
        })));
    };
    let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
    let service = pg_service_for_read(&state, pool);
    check_table_read_permission(service.rbac(), table_desc, &caller_props)?;

    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
    let is_required = if always_required {
        true
    } else {
        sqlx::query_scalar::<_, bool>(
            r#"SELECT COALESCE("requireUniqueNames", false) FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?
        .unwrap_or(false)
    };

    let norm_key = normalize_unique_name_key(&raw_name);
    if norm_key.is_empty() {
        return Ok(no_cache_json(json!({
            "isRequired": is_required,
            "takenBy": null,
            "isTakenByUnreadable": false,
        })));
    }

    let has_archived = find_column(table_desc, "isArchived").is_some();
    let tbl_sql =
        quote_table_ident(&table_name).map_err(|e| DomainError::Internal(e.to_string()))?;
    let col_sql = quote_ident(name_col).map_err(|e| DomainError::Internal(e.to_string()))?;
    let archived_expr = if has_archived {
        r#"COALESCE("isArchived", false)"#
    } else {
        "false"
    };
    let name_key = name_key_sql(&format!("{col_sql}::text"));
    let wanted_key = name_key_sql("$2::text");
    let sql = if except_id.is_some() {
        format!(
            r#"SELECT "_id", {col_sql}::text, {archived_expr}
               FROM {tbl_sql}
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND {name_key} = {wanted_key}
                 AND "_id" != $3
               ORDER BY 3 ASC, "createdAt" ASC LIMIT 1"#
        )
    } else {
        format!(
            r#"SELECT "_id", {col_sql}::text, {archived_expr}
               FROM {tbl_sql}
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND {name_key} = {wanted_key}
               ORDER BY 3 ASC, "createdAt" ASC LIMIT 1"#
        )
    };
    let hit: Option<(Uuid, Option<String>, bool)> = if let Some(ex) = except_id {
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(&raw_name)
            .bind(ex)
            .fetch_optional(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?
    } else {
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(&raw_name)
            .fetch_optional(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?
    };

    let Some((holder_id, holder_name, is_archived)) = hit else {
        return Ok(no_cache_json(json!({
            "isRequired": is_required,
            "takenBy": null,
            "isTakenByUnreadable": false,
        })));
    };

    let can_read_holder = if caller_props.is_root {
        true
    } else {
        let mut q = Map::new();
        q.insert("_id".to_string(), Value::String(holder_id.to_string()));
        q.insert("projectId".to_string(), Value::String(project_id.clone()));
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        match service
            .find_by(
                table_desc,
                q,
                Some(&select),
                None,
                0,
                1,
                &caller_props,
                false,
            )
            .await
        {
            Ok(found) => !found.rows.is_empty(),
            Err(ref err) if is_read_refusal(err) => false,
            Err(err) => return Err(err.into()),
        }
    };

    if can_read_holder {
        Ok(no_cache_json(json!({
            "isRequired": is_required,
            "takenBy": {
                "id": holder_id.to_string().to_ascii_lowercase(),
                "name": holder_name.unwrap_or_default(),
                "isArchived": is_archived,
            },
            "isTakenByUnreadable": false,
        })))
    } else {
        Ok(no_cache_json(json!({
            "isRequired": is_required,
            "takenBy": null,
            "isTakenByUnreadable": is_required,
        })))
    }
}

/// `GET /unique-names/duplicates` (`UniqueNamesAPI.ts`, #14411).
pub(super) async fn get_unique_name_duplicates(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let Some(pool) = state.store.pg_pool() else {
        return Ok(no_cache_json(json!({
            "requireUniqueNames": false,
            "kinds": [],
        })));
    };
    let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
    let service = pg_service_for_read(&state, pool);
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
    let require_unique_names = sqlx::query_scalar::<_, bool>(
        r#"SELECT COALESCE("requireUniqueNames", false) FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(pid)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?
    .unwrap_or(false);

    let mut kinds: Vec<Value> = Vec::new();
    for spec in all_unique_when_required_specs() {
        let Some(table_desc) = find_table(spec.table_name) else {
            continue;
        };
        if find_column(table_desc, "projectId").is_none()
            || find_column(table_desc, spec.column).is_none()
        {
            continue;
        }
        match check_table_read_permission(service.rbac(), table_desc, &caller_props) {
            Ok(()) => {}
            Err(ref err) if is_read_refusal(err) => continue,
            Err(err) => return Err(err.into()),
        }
        let has_archived = find_column(table_desc, "isArchived").is_some();
        let Ok(tbl_sql) = quote_table_ident(spec.table_name) else {
            continue;
        };
        let Ok(col_sql) = quote_ident(spec.column) else {
            continue;
        };
        let archived_expr = if has_archived {
            r#"COALESCE("isArchived", false)"#
        } else {
            "false"
        };
        let sql = format!(
            r#"SELECT "_id", {col_sql}::text, "createdAt", {archived_expr}
               FROM {tbl_sql}
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND {col_sql} IS NOT NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#
        );
        let rows: Vec<(Uuid, Option<String>, DateTime<Utc>, bool)> =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(pid)
                .fetch_all(pool)
                .await
                .map_err(|e| DomainError::Internal(e.to_string()))?;

        let mut by_key: BTreeMap<String, Vec<DuplicateRecordEntry>> = BTreeMap::new();
        for (id, raw_name, created_at, is_archived) in rows {
            let Some(name) = raw_name else { continue };
            let key = normalize_unique_name_key(&name);
            if key.is_empty() {
                continue;
            }
            by_key.entry(key).or_default().push(DuplicateRecordEntry {
                uuid: id,
                id_lower: id.to_string().to_ascii_lowercase(),
                name,
                created_at: created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                is_archived,
            });
        }

        let dup_groups: Vec<Vec<DuplicateRecordEntry>> =
            by_key.into_values().filter(|v| v.len() >= 2).collect();
        if dup_groups.is_empty() {
            continue;
        }
        let group_count = dup_groups.len();
        let shown_groups: Vec<(usize, Vec<DuplicateRecordEntry>)> = dup_groups
            .into_iter()
            .take(MAX_DUPLICATE_GROUPS_PER_KIND)
            .map(|recs| {
                let count = recs.len();
                let slice = recs
                    .into_iter()
                    .take(MAX_DUPLICATE_RECORDS_PER_GROUP)
                    .collect();
                (count, slice)
            })
            .collect();
        let shown_ids: Vec<Uuid> = shown_groups
            .iter()
            .flat_map(|(_, recs)| recs.iter().map(|entry| entry.uuid))
            .collect();

        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert(spec.column.to_string(), Value::Bool(true));
        select.insert("createdAt".to_string(), Value::Bool(true));
        if has_archived {
            select.insert("isArchived".to_string(), Value::Bool(true));
        }
        let readable = match read_visible_rows_by_ids(
            &service,
            table_desc,
            &project_id,
            &shown_ids,
            &select,
            &caller_props,
        )
        .await
        {
            Ok(map) => map,
            Err(ref err) if is_read_refusal(err) => continue,
            Err(err) => return Err(err.into()),
        };

        let mut groups_json: Vec<Value> = Vec::new();
        for (total_in_group, recs) in shown_groups {
            let mut records_json: Vec<Value> = Vec::new();
            let mut first_name = String::new();
            for entry in recs {
                let Some(row) = readable.get(&entry.id_lower) else {
                    continue;
                };
                let name = {
                    let text = extract_row_text(row, spec.column);
                    if text.is_empty() {
                        entry.name
                    } else {
                        text
                    }
                };
                if first_name.is_empty() {
                    first_name = name.clone();
                }
                let created_at =
                    extract_row_timestamp(row, "createdAt").unwrap_or(entry.created_at);
                let is_archived = if has_archived {
                    row.get("isArchived")
                        .and_then(Value::as_bool)
                        .unwrap_or(entry.is_archived)
                } else {
                    false
                };
                records_json.push(json!({
                    "id": entry.id_lower,
                    "name": name,
                    "createdAt": created_at,
                    "isArchived": is_archived,
                }));
            }
            if records_json.is_empty() {
                continue;
            }
            groups_json.push(json!({
                "name": first_name,
                "count": total_in_group,
                "records": records_json,
            }));
        }
        if groups_json.is_empty() {
            continue;
        }
        kinds.push(json!({
            "tableName": spec.table_name,
            "pluralName": table_desc.plural_name,
            "groupCount": group_count,
            "groups": groups_json,
        }));
    }

    Ok(no_cache_json(json!({
        "requireUniqueNames": require_unique_names,
        "kinds": kinds,
    })))
}

/// `GET /project-server-impact` (`ProjectServerImpactAPI.ts`, `#12798`, `#14411`, `#16382`).
pub(super) async fn get_project_server_impact(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    let answer = super::server_impact::read_project_server_impact(&state).await;
    Ok(no_cache_json(answer.to_json()))
}

pub(super) fn is_reserved_or_loopback_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty()
        || h == "localhost"
        || h == "127.0.0.1"
        || h == "[::1]"
        || h == "::1"
        || h == "0.0.0.0"
        || h == "example.com"
        || h == "example.org"
        || h == "example.net"
    {
        return true;
    }
    h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".test")
        || h.ends_with(".invalid")
        || h.ends_with(".example")
        || h.ends_with(".example.com")
        || h.ends_with(".example.org")
        || h.ends_with(".example.net")
}

pub(super) fn is_valid_install_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return false;
    }
    let host = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .map(|s| format!("{s}]"))
            .unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or("").to_string()
    };
    !is_reserved_or_loopback_host(&host)
}

pub(super) fn is_reserved_email(email: &str) -> bool {
    email
        .rsplit_once('@')
        .is_some_and(|(_, domain)| is_reserved_or_loopback_host(domain))
}

pub(super) async fn record_open_source_deployment_pg(
    pool: &sqlx::PgPool,
    instance_url: &str,
    version: &str,
    email: Option<&str>,
    name: Option<&str>,
    company_name: Option<&str>,
    company_phone: Option<&str>,
) -> Result<(), DomainError> {
    let trimmed = instance_url.trim();
    let alt = if let Some(stripped) = trimmed.strip_suffix('/') {
        stripped.to_string()
    } else {
        format!("{trimmed}/")
    };
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OpenSourceDeployment"
           WHERE "instanceUrl" IN ($1, $2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(trimmed)
    .bind(&alt)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let ver: String = version.trim().chars().take(100).collect();
    let ver = if ver.is_empty() {
        "unknown".to_string()
    } else {
        ver
    };

    if let Some(id) = existing {
        // Preserve already-recorded contact metadata on existing rows so unauthenticated callers
        // cannot overwrite another installation's registered contact details.
        sqlx::query(
            r#"UPDATE "OpenSourceDeployment"
               SET "oneuptimeVersion" = $1,
                   "lastSeenAt" = now(),
                   "updatedAt" = now(),
                   email = COALESCE(NULLIF(email, ''), NULLIF($2, '')),
                   name = COALESCE(NULLIF(name, ''), NULLIF($3, '')),
                   "companyName" = COALESCE(NULLIF("companyName", ''), NULLIF($4, '')),
                   "companyPhoneNumber" = COALESCE(NULLIF("companyPhoneNumber", ''), NULLIF($5, ''))
               WHERE "_id" = $6 AND "deletedAt" IS NULL"#,
        )
        .bind(&ver)
        .bind(email.unwrap_or("").chars().take(100).collect::<String>())
        .bind(name.unwrap_or("").chars().take(100).collect::<String>())
        .bind(
            company_name
                .unwrap_or("")
                .chars()
                .take(100)
                .collect::<String>(),
        )
        .bind(
            company_phone
                .unwrap_or("")
                .chars()
                .take(30)
                .collect::<String>(),
        )
        .bind(id)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        sqlx::query(
            r#"INSERT INTO "OpenSourceDeployment"
               ("_id", "createdAt", "updatedAt", version, email, name, "companyName", "companyPhoneNumber", "oneuptimeVersion", "instanceUrl", "lastSeenAt",
                   "createdByActorType")
               VALUES ($1, now(), now(), 1, $2, $3, $4, $5, $6, $7, now(), 'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(email.map(|s| s.chars().take(100).collect::<String>()))
        .bind(name.map(|s| s.chars().take(100).collect::<String>()))
        .bind(company_name.map(|s| s.chars().take(100).collect::<String>()))
        .bind(company_phone.map(|s| s.chars().take(30).collect::<String>()))
        .bind(&ver)
        .bind(trimmed.chars().take(100).collect::<String>())
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    }
    Ok(())
}

/// Per-IP rate limit for unauthenticated `/open-source-deployment/{register,check-in}` calls
/// (20 requests per 15-minute window per client IP, bounded memory).
const OSS_DEPLOYMENT_RATE_LIMIT_MAX: u32 = 20;
const OSS_DEPLOYMENT_RATE_LIMIT_WINDOW: std::time::Duration =
    std::time::Duration::from_secs(15 * 60);
const OSS_DEPLOYMENT_RATE_LIMIT_MAX_BUCKETS: usize = 4096;

static OSS_DEPLOYMENT_RATE_LIMITS: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, (std::time::Instant, u32)>>,
> = std::sync::LazyLock::new(|| parking_lot::Mutex::new(std::collections::HashMap::new()));

/// Bounded in-flight concurrency semaphore for outbound `OPEN_SOURCE_DEPLOYMENT_WEBHOOK_URL` calls.
static OSS_DEPLOYMENT_WEBHOOK_PERMITS: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(4)));

fn check_oss_deployment_rate_limit(
    state: &CoreDomainState,
    headers: &HeaderMap,
    peer: Option<std::net::IpAddr>,
) -> Result<(), DomainError> {
    let key = crate::client_ip(state, headers, peer);
    let now = std::time::Instant::now();
    let mut map = OSS_DEPLOYMENT_RATE_LIMITS.lock();
    if map.len() >= OSS_DEPLOYMENT_RATE_LIMIT_MAX_BUCKETS {
        map.retain(|_, (started, _)| {
            now.saturating_duration_since(*started) < OSS_DEPLOYMENT_RATE_LIMIT_WINDOW
        });
        if map.len() >= OSS_DEPLOYMENT_RATE_LIMIT_MAX_BUCKETS {
            // Evict only the oldest quarter of buckets so active attackers cannot reset limits.
            let mut by_age: Vec<(String, std::time::Instant)> =
                map.iter().map(|(k, (s, _))| (k.clone(), *s)).collect();
            by_age.sort_unstable_by_key(|(_, started)| *started);
            let evict_count = (OSS_DEPLOYMENT_RATE_LIMIT_MAX_BUCKETS / 4).max(1);
            for (oldest_key, _) in by_age.into_iter().take(evict_count) {
                map.remove(&oldest_key);
            }
        }
    }
    let entry = map.entry(key).or_insert((now, 0));
    if now.saturating_duration_since(entry.0) >= OSS_DEPLOYMENT_RATE_LIMIT_WINDOW {
        *entry = (now, 1);
        return Ok(());
    }
    if entry.1 >= OSS_DEPLOYMENT_RATE_LIMIT_MAX {
        return Err(DomainError::TooManyRequests(
            "Too many open-source deployment requests. Please try again later.".to_string(),
        ));
    }
    entry.1 += 1;
    Ok(())
}

/// `POST /open-source-deployment/register` (`OpenSourceDeploymentAPI.ts`, #14411).
pub(super) async fn register_open_source_deployment(
    State(state): State<Arc<CoreDomainState>>,
    crate::ClientPeer(peer): crate::ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, DomainError> {
    check_oss_deployment_rate_limit(&state, &headers, peer)?;
    let payload = parse_json_object(&body).unwrap_or_default();
    let str_field = |k: &str| {
        payload
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let instance_url = str_field("instanceUrl").unwrap_or_default();
    let email = str_field("email").unwrap_or_default();
    if !is_valid_install_url(&instance_url) || is_reserved_email(&email) {
        return Ok(no_cache_json(json!({})));
    }
    let version = str_field("oneuptimeVersion").unwrap_or_else(|| "unknown".to_string());
    let name = str_field("name");
    let company_name = str_field("companyName");
    let company_phone = str_field("companyPhoneNumber");
    if let Some(pool) = state.store.pg_pool() {
        record_open_source_deployment_pg(
            pool,
            &instance_url,
            &version,
            (!email.is_empty()).then_some(email.as_str()),
            name.as_deref(),
            company_name.as_deref(),
            company_phone.as_deref(),
        )
        .await?;
    }
    if let Some(webhook_url) = state.config.open_source_deployment_webhook_url.clone() {
        if let Ok(permit) = Arc::clone(&OSS_DEPLOYMENT_WEBHOOK_PERMITS).try_acquire_owned() {
            let payload = json!({
                "email": email,
                "name": name.unwrap_or_default(),
                "companyName": company_name.unwrap_or_default(),
                "companyPhoneNumber": company_phone.unwrap_or_default(),
                "oneuptimeVersion": version,
                "instanceUrl": instance_url,
            });
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                ou_runtime::requests::spawn_on(&handle, async move {
                    let _permit = permit;
                    let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                        .redirect(reqwest::redirect::Policy::none())
                        .timeout(std::time::Duration::from_secs(15))
                        .build()
                        .unwrap_or_else(|_| {
                            ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                                .redirect(reqwest::redirect::Policy::none())
                                .build()
                                .unwrap_or_default()
                        });
                    match http.post(&webhook_url).json(&payload).send().await {
                        Ok(resp) if !resp.status().is_success() => {
                            tracing::error!(
                                status = resp.status().as_u16(),
                                "OpenSourceDeployment webhook delivery returned non-2xx"
                            );
                        }
                        Err(err) => {
                            tracing::error!(
                                error = %err.without_url(),
                                "OpenSourceDeployment webhook delivery failed"
                            );
                        }
                        Ok(_) => {}
                    }
                });
            }
        } else {
            tracing::warn!(
                "Skipping OpenSourceDeployment webhook dispatch: concurrent delivery cap reached"
            );
        }
    }
    Ok(no_cache_json(json!({})))
}

/// `POST /open-source-deployment/check-in` (`OpenSourceDeploymentAPI.ts`, #14411).
pub(super) async fn check_in_open_source_deployment(
    State(state): State<Arc<CoreDomainState>>,
    crate::ClientPeer(peer): crate::ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, DomainError> {
    check_oss_deployment_rate_limit(&state, &headers, peer)?;
    let payload = parse_json_object(&body).unwrap_or_default();
    let instance_url = payload
        .get("instanceUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !is_valid_install_url(instance_url) {
        return Ok(no_cache_json(json!({})));
    }
    if let Some(pool) = state.store.pg_pool() {
        let version = payload
            .get("oneuptimeVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown");
        record_open_source_deployment_pg(pool, instance_url, version, None, None, None, None)
            .await?;
    }
    Ok(no_cache_json(json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{CoreDomainConfig, CoreStore, InMemoryCoreStore, ProjectRecord};
    use http_body_util::BodyExt as _;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};

    #[tokio::test]
    async fn check_unique_name_in_memory_enforces_read_permission_and_returns_unclaimed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = Arc::new(InMemoryCoreStore::new());
        let auth = Arc::new(InMemoryAuthResolver::new("unique-name-mem-secret"));
        let pid = Uuid::new_v4().to_string();
        let uid = Uuid::new_v4().to_string();
        store.insert_project(ProjectRecord::new(&pid, "Acme"));
        auth.add_project(ProjectAuthState {
            project_id: pid.clone(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.set_user_global_permissions(
            &uid,
            UserGlobalAccessPermission {
                project_ids: vec![pid.clone()],
                global_permissions: vec!["CurrentUser".into(), "User".into()],
            },
        );
        auth.set_user_tenant_permissions(
            &uid,
            &pid,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = auth.sign_user_jwt(&UserSessionClaims {
            user_id: uid,
            session_id: Some("sess".into()),
            is_master_admin: false,
            exp: None,
        })?;
        let state = Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            auth as Arc<dyn AuthResolver>,
            store as Arc<dyn CoreStore>,
        ));
        let mut headers = HeaderMap::new();
        headers.insert("authorization", format!("Bearer {token}").parse()?);
        headers.insert("tenantid", pid.parse()?);
        let qp = HashMap::from([
            ("tableName".to_string(), "Team".to_string()),
            ("name".to_string(), "Platform".to_string()),
        ]);
        let resp = check_unique_name(State(state), headers, Query(qp)).await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&resp.into_body().collect().await?.to_bytes())?;
        assert_eq!(body["isRequired"], json!(true));
        assert_eq!(body["takenBy"], Value::Null);
        assert_eq!(body["isTakenByUnreadable"], json!(false));
        Ok(())
    }

    #[test]
    fn open_source_deployment_rate_limit_throttles_excessive_requests_per_ip() {
        let store = Arc::new(InMemoryCoreStore::new());
        let auth = Arc::new(InMemoryAuthResolver::new("oss-rate-limit-secret"));
        let state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            auth as Arc<dyn AuthResolver>,
            store as Arc<dyn CoreStore>,
        );
        let peer = Some(std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1)));
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            axum::http::HeaderValue::from_static("198.51.100.1, 203.0.113.77"),
        );
        for _ in 0..OSS_DEPLOYMENT_RATE_LIMIT_MAX {
            assert!(check_oss_deployment_rate_limit(&state, &headers, peer).is_ok());
        }
        assert!(matches!(
            check_oss_deployment_rate_limit(&state, &headers, peer),
            Err(DomainError::TooManyRequests(_))
        ));
        // Spoofing a different leftmost X-Forwarded-For behind the trusted proxy hop must not
        // bypass the rate limit for the real client IP (203.0.113.77).
        let mut spoofed = HeaderMap::new();
        spoofed.insert(
            "x-forwarded-for",
            axum::http::HeaderValue::from_static("198.51.100.99, 203.0.113.77"),
        );
        assert!(matches!(
            check_oss_deployment_rate_limit(&state, &spoofed, peer),
            Err(DomainError::TooManyRequests(_))
        ));
    }
}
