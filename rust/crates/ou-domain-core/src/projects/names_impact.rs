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
pub(super) const USED_BY_BULK_MAX_RECORDS: usize = 1000;
const VISIBLE_READ_CHUNK_SIZE: usize = 1000;
const USED_BY_TARGET_NOT_FOUND_MESSAGE: &str = "This record was not found in the project, or you may not read it. Check the link, or ask a Project Admin for access.";

fn pg_service_for_read(state: &CoreDomainState, pool: &PgPool) -> Arc<PgService> {
    if let Some(svc) = state.records.as_ref() {
        return Arc::clone(svc);
    }
    let cfg = PgServiceConfig {
        rbac: RbacEngine::new().with_billing_enabled(state.config.billing_enabled),
        encryption_secret: state.config.encryption_secret.clone(),
        ..PgServiceConfig::default()
    };
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    ))
}

fn is_read_refusal(err: &DbError) -> bool {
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

fn extract_row_text(row: &PgRow, col: &str) -> String {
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

async fn read_visible_rows_by_ids(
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
    let sql = if except_id.is_some() {
        format!(
            r#"SELECT "_id", {col_sql}::text, {archived_expr}
               FROM {tbl_sql}
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND lower(btrim(regexp_replace({col_sql}::text, '\s+', ' ', 'g'))) = $2
                 AND "_id" != $3
               ORDER BY 3 ASC, "createdAt" ASC LIMIT 1"#
        )
    } else {
        format!(
            r#"SELECT "_id", {col_sql}::text, {archived_expr}
               FROM {tbl_sql}
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND lower(btrim(regexp_replace({col_sql}::text, '\s+', ' ', 'g'))) = $2
               ORDER BY 3 ASC, "createdAt" ASC LIMIT 1"#
        )
    };
    let hit: Option<(Uuid, Option<String>, bool)> = if let Some(ex) = except_id {
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(&norm_key)
            .bind(ex)
            .fetch_optional(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?
    } else {
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .bind(&norm_key)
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

/// `GET /project-server-impact` (`ProjectServerImpactAPI.ts`, #14411).
pub(super) async fn get_project_server_impact(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    Ok(no_cache_json(json!({
        "telemetryDelayed": null,
        "notificationsDelayed": null,
        "monitorsCheckedLate": null,
    })))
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
        sqlx::query(
            r#"UPDATE "OpenSourceDeployment"
               SET "oneuptimeVersion" = $1,
                   "lastSeenAt" = now(),
                   "updatedAt" = now(),
                   email = COALESCE(NULLIF($2, ''), email),
                   name = COALESCE(NULLIF($3, ''), name),
                   "companyName" = COALESCE(NULLIF($4, ''), "companyName"),
                   "companyPhoneNumber" = COALESCE(NULLIF($5, ''), "companyPhoneNumber")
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
               ("_id", "createdAt", "updatedAt", version, email, name, "companyName", "companyPhoneNumber", "oneuptimeVersion", "instanceUrl", "lastSeenAt")
               VALUES ($1, now(), now(), 1, $2, $3, $4, $5, $6, $7, now())"#,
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

/// `POST /open-source-deployment/register` (`OpenSourceDeploymentAPI.ts`, #14411).
pub(super) async fn register_open_source_deployment(
    State(state): State<Arc<CoreDomainState>>,
    body: Bytes,
) -> Result<Response, DomainError> {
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
        let payload = json!({
            "email": email,
            "name": name.unwrap_or_default(),
            "companyName": company_name.unwrap_or_default(),
            "companyPhoneNumber": company_phone.unwrap_or_default(),
            "oneuptimeVersion": version,
            "instanceUrl": instance_url,
        });
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let http = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                    .timeout(std::time::Duration::from_secs(15))
                    .build()
                    .unwrap_or_else(|_| {
                        ou_http_kit::trusting_process_roots(reqwest::Client::builder())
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
    }
    Ok(no_cache_json(json!({})))
}

/// `POST /open-source-deployment/check-in` (`OpenSourceDeploymentAPI.ts`, #14411).
pub(super) async fn check_in_open_source_deployment(
    State(state): State<Arc<CoreDomainState>>,
    body: Bytes,
) -> Result<Response, DomainError> {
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

#[derive(Clone, Copy)]
pub(super) struct UsedByQuerySpec {
    pub(super) relation: &'static str,
    pub(super) row_kind: &'static str,
    pub(super) row_table: &'static str,
    pub(super) name_col: &'static str,
    pub(super) sql_ids: &'static str,
    pub(super) is_one_record_only: bool,
}

fn used_by_target_table(kind: &str) -> Option<&'static PgTableDescriptor> {
    let table_name = match kind {
        "monitor" => "Monitor",
        "on-call-schedule" => "OnCallDutyPolicySchedule",
        "service" => "Service",
        "status-page" => "StatusPage",
        "team" => "Team",
        "label" => "Label",
        "on-call-policy" => "OnCallDutyPolicy",
        "monitor-group" => "MonitorGroup",
        "slo" => "ServiceLevelObjective",
        _ => return None,
    };
    find_table(table_name)
}

pub(super) fn used_by_specs_for_kind(kind: &str) -> Option<&'static [UsedByQuerySpec]> {
    static MONITOR_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "MonitorStatusPages",
            row_kind: "StatusPage",
            row_table: "StatusPage",
            name_col: "name",
            sql_ids: r#"SELECT DISTINCT sp."_id" FROM "StatusPageResource" spr JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId" WHERE spr."monitorId" = ANY($1::uuid[]) AND spr."projectId" = $2 AND spr."deletedAt" IS NULL AND sp."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "MonitorGroups",
            row_kind: "MonitorGroup",
            row_table: "MonitorGroup",
            name_col: "name",
            sql_ids: r#"SELECT DISTINCT mg."_id" FROM "MonitorGroupResource" mgr JOIN "MonitorGroup" mg ON mg."_id" = mgr."monitorGroupId" WHERE mgr."monitorId" = ANY($1::uuid[]) AND mgr."projectId" = $2 AND mgr."deletedAt" IS NULL AND mg."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "MonitorSlos",
            row_kind: "ServiceLevelObjective",
            row_table: "ServiceLevelObjective",
            name_col: "name",
            sql_ids: r#"SELECT DISTINCT slo."_id" FROM "ServiceLevelObjectiveMonitor" slom JOIN "ServiceLevelObjective" slo ON slo."_id" = slom."serviceLevelObjectiveId" WHERE slom."monitorId" = ANY($1::uuid[]) AND slo."projectId" = $2 AND slo."deletedAt" IS NULL AND COALESCE(slo."isArchived", false) = false"#,
            is_one_record_only: false,
        },
    ];
    static SCHEDULE_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "ScheduleOnCallPolicies",
        row_kind: "OnCallDutyPolicy",
        row_table: "OnCallDutyPolicy",
        name_col: "name",
        sql_ids: r#"SELECT DISTINCT p."_id" FROM "OnCallDutyPolicyEscalationRuleSchedule" ers JOIN "OnCallDutyPolicy" p ON p."_id" = ers."onCallDutyPolicyId" WHERE ers."onCallDutyPolicyScheduleId" = ANY($1::uuid[]) AND ers."projectId" = $2 AND ers."deletedAt" IS NULL AND p."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static SERVICE_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "ServiceMonitors",
        row_kind: "Monitor",
        row_table: "Monitor",
        name_col: "name",
        sql_ids: r#"SELECT DISTINCT m."_id" FROM "MonitorService" ms JOIN "Monitor" m ON m."_id" = ms."monitorId" WHERE ms."serviceId" = ANY($1::uuid[]) AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static STATUS_PAGE_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "StatusPageMaintenance",
        row_kind: "ScheduledMaintenance",
        row_table: "ScheduledMaintenance",
        name_col: "title",
        sql_ids: r#"SELECT DISTINCT sm."_id" FROM "ScheduledMaintenanceStatusPage" smsp JOIN "ScheduledMaintenance" sm ON sm."_id" = smsp."scheduledMaintenanceId" WHERE smsp."statusPageId" = ANY($1::uuid[]) AND sm."projectId" = $2 AND sm."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static TEAM_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "TeamOnCallPolicies",
            row_kind: "OnCallDutyPolicy",
            row_table: "OnCallDutyPolicy",
            name_col: "name",
            sql_ids: r#"SELECT DISTINCT p."_id" FROM "OnCallDutyPolicyEscalationRuleTeam" ert JOIN "OnCallDutyPolicy" p ON p."_id" = ert."onCallDutyPolicyId" WHERE ert."teamId" = ANY($1::uuid[]) AND ert."projectId" = $2 AND ert."deletedAt" IS NULL AND p."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "TeamOwnedMonitors",
            row_kind: "Monitor",
            row_table: "Monitor",
            name_col: "name",
            sql_ids: r#"SELECT DISTINCT m."_id" FROM "MonitorOwnerTeam" ot JOIN "Monitor" m ON m."_id" = ot."monitorId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND m."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "TeamOwnedStatusPages",
            row_kind: "StatusPage",
            row_table: "StatusPage",
            name_col: "name",
            sql_ids: r#"SELECT DISTINCT sp."_id" FROM "StatusPageOwnerTeam" ot JOIN "StatusPage" sp ON sp."_id" = ot."statusPageId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND sp."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "TeamOwnedServices",
            row_kind: "Service",
            row_table: "Service",
            name_col: "name",
            sql_ids: r#"SELECT DISTINCT s."_id" FROM "ServiceOwnerTeam" ot JOIN "Service" s ON s."_id" = ot."serviceId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND s."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
    ];
    static LABEL_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "LabelMonitors",
            row_kind: "Monitor",
            row_table: "Monitor",
            name_col: "name",
            sql_ids: r#"SELECT DISTINCT m."_id" FROM "MonitorLabel" ml JOIN "Monitor" m ON m."_id" = ml."monitorId" WHERE ml."labelId" = ANY($1::uuid[]) AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "LabelStatusPages",
            row_kind: "StatusPage",
            row_table: "StatusPage",
            name_col: "name",
            sql_ids: r#"SELECT DISTINCT sp."_id" FROM "StatusPageLabel" spl JOIN "StatusPage" sp ON sp."_id" = spl."statusPageId" WHERE spl."labelId" = ANY($1::uuid[]) AND sp."projectId" = $2 AND sp."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "LabelIncidents",
            row_kind: "Incident",
            row_table: "Incident",
            name_col: "title",
            sql_ids: r#"SELECT DISTINCT i."_id" FROM "IncidentLabel" il JOIN "Incident" i ON i."_id" = il."incidentId" WHERE il."labelId" = ANY($1::uuid[]) AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
    ];
    static POLICY_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "OnCallPolicyRules",
        row_kind: "IncidentOnCallRule",
        row_table: "IncidentOnCallRule",
        name_col: "name",
        sql_ids: r#"SELECT DISTINCT r."_id" FROM "IncidentOnCallRuleOnCallDutyPolicy" j JOIN "IncidentOnCallRule" r ON r."_id" = j."incidentOnCallRuleId" WHERE j."onCallDutyPolicyId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static MONITOR_GROUP_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "MonitorGroupStatusPages",
        row_kind: "StatusPage",
        row_table: "StatusPage",
        name_col: "name",
        sql_ids: r#"SELECT DISTINCT sp."_id" FROM "StatusPageResource" spr JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId" WHERE spr."monitorGroupId" = ANY($1::uuid[]) AND spr."projectId" = $2 AND spr."deletedAt" IS NULL AND sp."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static SLO_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "SloBurnRateRules",
            row_kind: "SloBurnRateRule",
            row_table: "ServiceLevelObjectiveBurnRateRule",
            name_col: "name",
            sql_ids: r#"SELECT DISTINCT r."_id" FROM "ServiceLevelObjectiveBurnRateRule" r WHERE r."serviceLevelObjectiveId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "SloErrorBudgetPolicies",
            row_kind: "SloErrorBudgetPolicyTier",
            row_table: "ServiceLevelObjectiveErrorBudgetPolicyTier",
            name_col: "name",
            sql_ids: r#"SELECT DISTINCT r."_id" FROM "ServiceLevelObjectiveErrorBudgetPolicyTier" r WHERE r."serviceLevelObjectiveId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
    ];

    match kind {
        "monitor" => Some(MONITOR_SPECS),
        "on-call-schedule" => Some(SCHEDULE_SPECS),
        "service" => Some(SERVICE_SPECS),
        "status-page" => Some(STATUS_PAGE_SPECS),
        "team" => Some(TEAM_SPECS),
        "label" => Some(LABEL_SPECS),
        "on-call-policy" => Some(POLICY_SPECS),
        "monitor-group" => Some(MONITOR_GROUP_SPECS),
        "slo" => Some(SLO_SPECS),
        _ => None,
    }
}

pub(super) fn used_by_unknown_kind_error() -> DomainError {
    DomainError::BadData(
        "This kind of record does not show what uses it. Ask about a monitor, an on-call schedule, an on-call policy, a service, a status page, a team, a label, a monitor group or an SLO."
            .to_string(),
    )
}

async fn assert_can_read_used_by_target(
    service: &PgService,
    target_table: &'static PgTableDescriptor,
    record_id: Uuid,
    project_id: &str,
    caller_props: &InteractionProps,
) -> Result<(), DomainError> {
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(record_id.to_string()));
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let readable = match service
        .find_by(
            target_table,
            query,
            Some(&select),
            None,
            0,
            1,
            caller_props,
            false,
        )
        .await
    {
        Ok(found) => !found.rows.is_empty(),
        Err(ref err) if is_read_refusal(err) => false,
        Err(err) => return Err(err.into()),
    };
    if !readable {
        return Err(DomainError::NotFound(
            USED_BY_TARGET_NOT_FOUND_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

async fn filter_readable_used_by_targets(
    service: &PgService,
    target_table: &'static PgTableDescriptor,
    ids: &[Uuid],
    project_id: &str,
    caller_props: &InteractionProps,
) -> Result<Vec<Uuid>, DomainError> {
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let readable = match read_visible_rows_by_ids(
        service,
        target_table,
        project_id,
        ids,
        &select,
        caller_props,
    )
    .await
    {
        Ok(map) => map,
        Err(ref err) if is_read_refusal(err) => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    Ok(ids
        .iter()
        .copied()
        .filter(|id| readable.contains_key(&id.to_string().to_ascii_lowercase()))
        .collect())
}

struct UsedByEvalContext<'a> {
    pool: &'a PgPool,
    service: &'a PgService,
    project_id: &'a str,
    pid: Uuid,
    caller_props: &'a InteractionProps,
}

async fn evaluate_used_by_spec(
    ctx: &UsedByEvalContext<'_>,
    spec: &UsedByQuerySpec,
    target_ids: &[Uuid],
    page: Option<(usize, usize)>,
) -> Result<(u64, u64, Vec<Value>), DomainError> {
    let matching_ids: Vec<Uuid> = sqlx::query_scalar(spec.sql_ids)
        .bind(target_ids)
        .bind(ctx.pid)
        .fetch_all(ctx.pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    let total = matching_ids.len() as u64;
    if total == 0 {
        return Ok((0, 0, Vec::new()));
    }
    let row_table = find_table(spec.row_table).ok_or_else(|| {
        DomainError::Internal(format!(
            "UsedBy table '{}' missing from schema.",
            spec.row_table
        ))
    })?;
    let id_values: Vec<Value> = matching_ids
        .iter()
        .map(|id| Value::String(id.to_string()))
        .collect();
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(ctx.project_id.to_string()),
    );
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": id_values }),
    );
    let visible = match ctx
        .service
        .count_by(row_table, query.clone(), None, ctx.caller_props, false)
        .await
    {
        Ok(res) => res.count.min(total),
        Err(ref err) if is_read_refusal(err) => 0,
        Err(err) => return Err(err.into()),
    };
    let hidden_count = total.saturating_sub(visible);

    let mut rows_json = Vec::new();
    if let Some((skip, limit)) = page {
        if visible > skip as u64 && limit > 0 {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert(spec.name_col.to_string(), Value::Bool(true));
            let mut sort = Map::new();
            sort.insert(spec.name_col.to_string(), Value::String("ASC".to_string()));
            match ctx
                .service
                .find_by(
                    row_table,
                    query,
                    Some(&select),
                    Some(&sort),
                    skip as u64,
                    u32::try_from(limit).unwrap_or(u32::MAX),
                    ctx.caller_props,
                    false,
                )
                .await
            {
                Ok(found) => {
                    for row in found.rows {
                        if let Some(id_lower) = extract_row_uuid(row.get("_id")) {
                            rows_json.push(json!({
                                "id": id_lower,
                                "name": extract_row_text(&row, spec.name_col),
                            }));
                        }
                    }
                }
                Err(ref err) if is_read_refusal(err) => {}
                Err(err) => return Err(err.into()),
            }
        }
    }
    Ok((visible, hidden_count, rows_json))
}

/// `GET /used-by/{recordKind}/{recordId}` (`UsedByAPI.ts`, #14411).
pub(super) async fn get_used_by_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path((record_kind, record_id)): Path<(String, String)>,
) -> Result<Response, DomainError> {
    let kind = record_kind.trim();
    let specs = used_by_specs_for_kind(kind).ok_or_else(used_by_unknown_kind_error)?;
    let target_table = used_by_target_table(kind).ok_or_else(used_by_unknown_kind_error)?;
    let parsed_id = Uuid::parse_str(record_id.trim()).map_err(|_| {
        DomainError::BadData(
            "The record's ID is missing or is not an ID. Open the record's page again and retry."
                .to_string(),
        )
    })?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let mut groups = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
        let service = pg_service_for_read(&state, pool);
        assert_can_read_used_by_target(
            &service,
            target_table,
            parsed_id,
            &project_id,
            &caller_props,
        )
        .await?;

        let ctx = UsedByEvalContext {
            pool,
            service: &service,
            project_id: &project_id,
            pid,
            caller_props: &caller_props,
        };
        let ids = [parsed_id];
        for spec in specs {
            let (count, hidden_count, rows_json) =
                evaluate_used_by_spec(&ctx, spec, &ids, Some((0, USED_BY_PREVIEW_ROW_COUNT)))
                    .await?;
            groups.push(json!({
                "relation": spec.relation,
                "rowKind": spec.row_kind,
                "count": count,
                "hiddenCount": hidden_count,
                "rows": rows_json,
            }));
        }
    }
    Ok(no_cache_json(json!({
        "recordKind": kind,
        "recordId": parsed_id.to_string().to_ascii_lowercase(),
        "groups": groups,
    })))
}

/// `GET /used-by/{recordKind}/{recordId}/{relation}` (`UsedByAPI.ts`, #14411).
pub(super) async fn get_used_by_relation_page(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path((record_kind, record_id, relation)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
    let kind = record_kind.trim();
    let specs = used_by_specs_for_kind(kind).ok_or_else(used_by_unknown_kind_error)?;
    let target_table = used_by_target_table(kind).ok_or_else(used_by_unknown_kind_error)?;
    let parsed_id = Uuid::parse_str(record_id.trim()).map_err(|_| {
        DomainError::BadData(
            "The record's ID is missing or is not an ID. Open the record's page again and retry."
                .to_string(),
        )
    })?;
    let spec = specs
        .iter()
        .find(|s| s.relation == relation.trim())
        .ok_or_else(|| {
            DomainError::BadData(
                "This is not something that can refer to a record. Ask for one of the relations the record's summary lists."
                    .to_string(),
            )
        })?;
    let skip = qp
        .get("skip")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let limit = qp
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(USED_BY_PAGE_SIZE)
        .clamp(1, USED_BY_MAX_PAGE_SIZE);

    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let (count, hidden_count, rows_json) = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
        let service = pg_service_for_read(&state, pool);
        assert_can_read_used_by_target(
            &service,
            target_table,
            parsed_id,
            &project_id,
            &caller_props,
        )
        .await?;

        let ctx = UsedByEvalContext {
            pool,
            service: &service,
            project_id: &project_id,
            pid,
            caller_props: &caller_props,
        };
        let ids = [parsed_id];
        evaluate_used_by_spec(&ctx, spec, &ids, Some((skip, limit))).await?
    } else {
        (0, 0, Vec::new())
    };

    Ok(no_cache_json(json!({
        "relation": spec.relation,
        "rowKind": spec.row_kind,
        "count": count,
        "hiddenCount": hidden_count,
        "skip": skip,
        "limit": limit,
        "rows": rows_json,
    })))
}

/// `POST /used-by/{recordKind}` (`UsedByAPI.ts`, #14411).
pub(super) async fn get_used_by_bulk_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path(record_kind): Path<String>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let kind = record_kind.trim();
    let specs = used_by_specs_for_kind(kind).ok_or_else(used_by_unknown_kind_error)?;
    let target_table = used_by_target_table(kind).ok_or_else(used_by_unknown_kind_error)?;
    let payload = parse_json_object(&body)?;
    let raw_ids = payload
        .get("recordIds")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            DomainError::BadData("recordIds must be a non-empty list of IDs.".to_string())
        })?;
    if raw_ids.is_empty() || raw_ids.len() > USED_BY_BULK_MAX_RECORDS {
        return Err(DomainError::BadData(format!(
            "recordIds must contain between 1 and {USED_BY_BULK_MAX_RECORDS} IDs."
        )));
    }
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for entry in raw_ids {
        let Some(s) = entry.as_str() else {
            return Err(DomainError::BadData(
                "recordIds must contain valid UUIDs.".to_string(),
            ));
        };
        let u = Uuid::parse_str(s.trim())
            .map_err(|_| DomainError::BadData("recordIds must contain valid UUIDs.".to_string()))?;
        if seen.insert(u) {
            ids.push(u);
        }
    }

    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload)).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let mut groups = Vec::new();
    let record_count = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
        let service = pg_service_for_read(&state, pool);
        let readable_ids = filter_readable_used_by_targets(
            &service,
            target_table,
            &ids,
            &project_id,
            &caller_props,
        )
        .await?;
        let ctx = UsedByEvalContext {
            pool,
            service: &service,
            project_id: &project_id,
            pid,
            caller_props: &caller_props,
        };
        for spec in specs.iter().filter(|s| !s.is_one_record_only) {
            let (count, hidden_count) = if readable_ids.is_empty() {
                (0, 0)
            } else {
                let (c, h, _) = evaluate_used_by_spec(&ctx, spec, &readable_ids, None).await?;
                (c, h)
            };
            groups.push(json!({
                "relation": spec.relation,
                "rowKind": spec.row_kind,
                "count": count,
                "hiddenCount": hidden_count,
            }));
        }
        readable_ids.len()
    } else {
        ids.len()
    };
    Ok(no_cache_json(json!({
        "recordKind": kind,
        "recordCount": record_count,
        "groups": groups,
    })))
}
