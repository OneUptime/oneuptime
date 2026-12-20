//! Shared names, unique names, and project server impact routes.

use super::*;

// ============================================================================
// Wave 4G (#14411): Shared Names, Unique Names, Project Server Impact,
// Open Source Deployment check-in, and Used-By delete-impact routes
// ============================================================================

pub(super) const MAX_DUPLICATE_GROUPS_PER_KIND: usize = 50;
pub(super) const MAX_DUPLICATE_RECORDS_PER_GROUP: usize = 10;
pub(super) const MAX_CHECKED_NAME_LENGTH: usize = 200;
pub(super) const USED_BY_PREVIEW_ROW_COUNT: usize = 3;
pub(super) const USED_BY_PAGE_SIZE: usize = 50;
pub(super) const USED_BY_MAX_PAGE_SIZE: usize = 100;
pub(super) const USED_BY_BULK_MAX_RECORDS: usize = 1000;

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

    let Some(pool) = state.store.pg_pool() else {
        return Ok(no_cache_json(if include_created_at {
            json!({ "groups": [], "createdAt": {} })
        } else {
            json!({ "groups": [] })
        }));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
    let Some(table_desc) = find_table(table_name) else {
        return Ok(no_cache_json(json!({ "groups": [] })));
    };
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
           ORDER BY "createdAt" ASC"#
    );
    let rows: Vec<(Uuid, Option<String>, DateTime<Utc>, bool)> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(pid)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut by_group: BTreeMap<(bool, String), Vec<(String, String)>> = BTreeMap::new();
    for (id, raw_name, created_at, is_archived) in rows {
        let Some(name) = raw_name else { continue };
        let key = normalize_unique_name_key(&name);
        if key.is_empty() {
            continue;
        }
        let bucket = (include_created_at && is_archived, key);
        by_group.entry(bucket).or_default().push((
            id.to_string().to_ascii_lowercase(),
            created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        ));
    }

    let mut groups: Vec<Vec<String>> = Vec::new();
    let mut created_at_map = Map::new();
    for entries in by_group.into_values() {
        if entries.len() < 2 {
            continue;
        }
        let mut ids = Vec::with_capacity(entries.len());
        for (id, created) in entries {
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

    let Some(pool) = state.store.pg_pool() else {
        return Ok(no_cache_json(json!({
            "isRequired": always_required,
            "takenBy": null,
            "isTakenByUnreadable": false,
        })));
    };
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

    let Some(table_desc) = find_table(&table_name) else {
        return Ok(no_cache_json(json!({
            "isRequired": is_required,
            "takenBy": null,
            "isTakenByUnreadable": false,
        })));
    };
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

    let taken_by = hit.map(|(id, name, is_archived)| {
        json!({
            "id": id.to_string().to_ascii_lowercase(),
            "name": name.unwrap_or_default(),
            "isArchived": is_archived,
        })
    });

    Ok(no_cache_json(json!({
        "isRequired": is_required,
        "takenBy": taken_by,
        "isTakenByUnreadable": false,
    })))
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
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#
        );
        let rows: Vec<(Uuid, Option<String>, DateTime<Utc>, bool)> =
            match sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(pid)
                .fetch_all(pool)
                .await
            {
                Ok(r) => r,
                Err(_) => continue,
            };

        let mut by_key: BTreeMap<String, Vec<(String, String, String, bool)>> = BTreeMap::new();
        for (id, raw_name, created_at, is_archived) in rows {
            let Some(name) = raw_name else { continue };
            let key = normalize_unique_name_key(&name);
            if key.is_empty() {
                continue;
            }
            by_key.entry(key).or_default().push((
                id.to_string().to_ascii_lowercase(),
                name,
                created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                is_archived,
            ));
        }

        let dup_groups: Vec<Vec<(String, String, String, bool)>> =
            by_key.into_values().filter(|v| v.len() >= 2).collect();
        if dup_groups.is_empty() {
            continue;
        }
        let group_count = dup_groups.len();
        let groups_json: Vec<Value> = dup_groups
            .into_iter()
            .take(MAX_DUPLICATE_GROUPS_PER_KIND)
            .map(|recs| {
                let count = recs.len();
                let first_name = recs
                    .first()
                    .map(|(_, n, _, _)| n.clone())
                    .unwrap_or_default();
                let records_json: Vec<Value> = recs
                    .into_iter()
                    .take(MAX_DUPLICATE_RECORDS_PER_GROUP)
                    .map(|(id, name, created_at, is_archived)| {
                        json!({
                            "id": id,
                            "name": name,
                            "createdAt": created_at,
                            "isArchived": is_archived,
                        })
                    })
                    .collect();
                json!({
                    "name": first_name,
                    "count": count,
                    "records": records_json,
                })
            })
            .collect();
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
    pub(super) sql_rows: &'static str,
    pub(super) sql_count: &'static str,
    pub(super) is_one_record_only: bool,
}

pub(super) fn used_by_specs_for_kind(kind: &str) -> Option<&'static [UsedByQuerySpec]> {
    static MONITOR_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "MonitorStatusPages",
            row_kind: "StatusPage",
            sql_rows: r#"SELECT DISTINCT sp."_id", COALESCE(sp."name", '') FROM "StatusPageResource" spr JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId" WHERE spr."monitorId" = ANY($1::uuid[]) AND spr."projectId" = $2 AND spr."deletedAt" IS NULL AND sp."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT spr."statusPageId") FROM "StatusPageResource" spr JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId" WHERE spr."monitorId" = ANY($1::uuid[]) AND spr."projectId" = $2 AND spr."deletedAt" IS NULL AND sp."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "MonitorGroups",
            row_kind: "MonitorGroup",
            sql_rows: r#"SELECT DISTINCT mg."_id", COALESCE(mg."name", '') FROM "MonitorGroupResource" mgr JOIN "MonitorGroup" mg ON mg."_id" = mgr."monitorGroupId" WHERE mgr."monitorId" = ANY($1::uuid[]) AND mgr."projectId" = $2 AND mgr."deletedAt" IS NULL AND mg."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT mgr."monitorGroupId") FROM "MonitorGroupResource" mgr JOIN "MonitorGroup" mg ON mg."_id" = mgr."monitorGroupId" WHERE mgr."monitorId" = ANY($1::uuid[]) AND mgr."projectId" = $2 AND mgr."deletedAt" IS NULL AND mg."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "MonitorSlos",
            row_kind: "ServiceLevelObjective",
            sql_rows: r#"SELECT DISTINCT slo."_id", COALESCE(slo."name", '') FROM "ServiceLevelObjective" slo WHERE slo."monitorId" = ANY($1::uuid[]) AND slo."projectId" = $2 AND slo."deletedAt" IS NULL AND COALESCE(slo."isArchived", false) = false ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT slo."_id") FROM "ServiceLevelObjective" slo WHERE slo."monitorId" = ANY($1::uuid[]) AND slo."projectId" = $2 AND slo."deletedAt" IS NULL AND COALESCE(slo."isArchived", false) = false"#,
            is_one_record_only: false,
        },
    ];
    static SCHEDULE_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "ScheduleOnCallPolicies",
        row_kind: "OnCallDutyPolicy",
        sql_rows: r#"SELECT DISTINCT p."_id", COALESCE(p."name", '') FROM "OnCallDutyPolicyEscalationRuleSchedule" ers JOIN "OnCallDutyPolicy" p ON p."_id" = ers."onCallDutyPolicyId" WHERE ers."onCallDutyPolicyScheduleId" = ANY($1::uuid[]) AND ers."projectId" = $2 AND ers."deletedAt" IS NULL AND p."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
        sql_count: r#"SELECT COUNT(DISTINCT ers."onCallDutyPolicyId") FROM "OnCallDutyPolicyEscalationRuleSchedule" ers JOIN "OnCallDutyPolicy" p ON p."_id" = ers."onCallDutyPolicyId" WHERE ers."onCallDutyPolicyScheduleId" = ANY($1::uuid[]) AND ers."projectId" = $2 AND ers."deletedAt" IS NULL AND p."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static SERVICE_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "ServiceMonitors",
        row_kind: "Monitor",
        sql_rows: r#"SELECT DISTINCT m."_id", COALESCE(m."name", '') FROM "ServiceMonitor" sm JOIN "Monitor" m ON m."_id" = sm."monitorId" WHERE sm."serviceId" = ANY($1::uuid[]) AND sm."projectId" = $2 AND sm."deletedAt" IS NULL AND m."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
        sql_count: r#"SELECT COUNT(DISTINCT sm."monitorId") FROM "ServiceMonitor" sm JOIN "Monitor" m ON m."_id" = sm."monitorId" WHERE sm."serviceId" = ANY($1::uuid[]) AND sm."projectId" = $2 AND sm."deletedAt" IS NULL AND m."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static STATUS_PAGE_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "StatusPageMaintenance",
        row_kind: "ScheduledMaintenance",
        sql_rows: r#"SELECT DISTINCT sm."_id", COALESCE(sm."title", '') FROM "ScheduledMaintenanceStatusPage" smsp JOIN "ScheduledMaintenance" sm ON sm."_id" = smsp."scheduledMaintenanceId" WHERE smsp."statusPageId" = ANY($1::uuid[]) AND sm."projectId" = $2 AND sm."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
        sql_count: r#"SELECT COUNT(DISTINCT sm."_id") FROM "ScheduledMaintenanceStatusPage" smsp JOIN "ScheduledMaintenance" sm ON sm."_id" = smsp."scheduledMaintenanceId" WHERE smsp."statusPageId" = ANY($1::uuid[]) AND sm."projectId" = $2 AND sm."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static TEAM_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "TeamOnCallPolicies",
            row_kind: "OnCallDutyPolicy",
            sql_rows: r#"SELECT DISTINCT p."_id", COALESCE(p."name", '') FROM "OnCallDutyPolicyEscalationRuleTeam" ert JOIN "OnCallDutyPolicy" p ON p."_id" = ert."onCallDutyPolicyId" WHERE ert."teamId" = ANY($1::uuid[]) AND ert."projectId" = $2 AND ert."deletedAt" IS NULL AND p."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT ert."onCallDutyPolicyId") FROM "OnCallDutyPolicyEscalationRuleTeam" ert JOIN "OnCallDutyPolicy" p ON p."_id" = ert."onCallDutyPolicyId" WHERE ert."teamId" = ANY($1::uuid[]) AND ert."projectId" = $2 AND ert."deletedAt" IS NULL AND p."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "TeamOwnedMonitors",
            row_kind: "Monitor",
            sql_rows: r#"SELECT DISTINCT m."_id", COALESCE(m."name", '') FROM "MonitorOwnerTeam" ot JOIN "Monitor" m ON m."_id" = ot."monitorId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND m."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT ot."monitorId") FROM "MonitorOwnerTeam" ot JOIN "Monitor" m ON m."_id" = ot."monitorId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND m."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "TeamOwnedStatusPages",
            row_kind: "StatusPage",
            sql_rows: r#"SELECT DISTINCT sp."_id", COALESCE(sp."name", '') FROM "StatusPageOwnerTeam" ot JOIN "StatusPage" sp ON sp."_id" = ot."statusPageId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND sp."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT ot."statusPageId") FROM "StatusPageOwnerTeam" ot JOIN "StatusPage" sp ON sp."_id" = ot."statusPageId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND sp."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "TeamOwnedServices",
            row_kind: "Service",
            sql_rows: r#"SELECT DISTINCT s."_id", COALESCE(s."name", '') FROM "ServiceOwnerTeam" ot JOIN "Service" s ON s."_id" = ot."serviceId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND s."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT ot."serviceId") FROM "ServiceOwnerTeam" ot JOIN "Service" s ON s."_id" = ot."serviceId" WHERE ot."teamId" = ANY($1::uuid[]) AND ot."projectId" = $2 AND ot."deletedAt" IS NULL AND s."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
    ];
    static LABEL_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "LabelMonitors",
            row_kind: "Monitor",
            sql_rows: r#"SELECT DISTINCT m."_id", COALESCE(m."name", '') FROM "MonitorLabel" ml JOIN "Monitor" m ON m."_id" = ml."monitorId" WHERE ml."labelId" = ANY($1::uuid[]) AND m."projectId" = $2 AND m."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT m."_id") FROM "MonitorLabel" ml JOIN "Monitor" m ON m."_id" = ml."monitorId" WHERE ml."labelId" = ANY($1::uuid[]) AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "LabelStatusPages",
            row_kind: "StatusPage",
            sql_rows: r#"SELECT DISTINCT sp."_id", COALESCE(sp."name", '') FROM "StatusPageLabel" spl JOIN "StatusPage" sp ON sp."_id" = spl."statusPageId" WHERE spl."labelId" = ANY($1::uuid[]) AND sp."projectId" = $2 AND sp."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT sp."_id") FROM "StatusPageLabel" spl JOIN "StatusPage" sp ON sp."_id" = spl."statusPageId" WHERE spl."labelId" = ANY($1::uuid[]) AND sp."projectId" = $2 AND sp."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "LabelIncidents",
            row_kind: "Incident",
            sql_rows: r#"SELECT DISTINCT i."_id", COALESCE(i."title", '') FROM "IncidentLabel" il JOIN "Incident" i ON i."_id" = il."incidentId" WHERE il."labelId" = ANY($1::uuid[]) AND i."projectId" = $2 AND i."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT i."_id") FROM "IncidentLabel" il JOIN "Incident" i ON i."_id" = il."incidentId" WHERE il."labelId" = ANY($1::uuid[]) AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
    ];
    static POLICY_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "OnCallPolicyRules",
        row_kind: "IncidentOnCallRule",
        sql_rows: r#"SELECT DISTINCT r."_id", COALESCE(r."name", '') FROM "IncidentOnCallRuleOnCallDutyPolicy" j JOIN "IncidentOnCallRule" r ON r."_id" = j."incidentOnCallRuleId" WHERE j."onCallDutyPolicyId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
        sql_count: r#"SELECT COUNT(DISTINCT r."_id") FROM "IncidentOnCallRuleOnCallDutyPolicy" j JOIN "IncidentOnCallRule" r ON r."_id" = j."incidentOnCallRuleId" WHERE j."onCallDutyPolicyId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static MONITOR_GROUP_SPECS: &[UsedByQuerySpec] = &[UsedByQuerySpec {
        relation: "MonitorGroupStatusPages",
        row_kind: "StatusPage",
        sql_rows: r#"SELECT DISTINCT sp."_id", COALESCE(sp."name", '') FROM "StatusPageResource" spr JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId" WHERE spr."monitorGroupId" = ANY($1::uuid[]) AND spr."projectId" = $2 AND spr."deletedAt" IS NULL AND sp."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
        sql_count: r#"SELECT COUNT(DISTINCT spr."statusPageId") FROM "StatusPageResource" spr JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId" WHERE spr."monitorGroupId" = ANY($1::uuid[]) AND spr."projectId" = $2 AND spr."deletedAt" IS NULL AND sp."deletedAt" IS NULL"#,
        is_one_record_only: false,
    }];
    static SLO_SPECS: &[UsedByQuerySpec] = &[
        UsedByQuerySpec {
            relation: "SloBurnRateRules",
            row_kind: "SloBurnRateRule",
            sql_rows: r#"SELECT DISTINCT r."_id", COALESCE(r."name", '') FROM "ServiceLevelObjectiveBurnRateRule" r WHERE r."serviceLevelObjectiveId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT r."_id") FROM "ServiceLevelObjectiveBurnRateRule" r WHERE r."serviceLevelObjectiveId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
            is_one_record_only: false,
        },
        UsedByQuerySpec {
            relation: "SloErrorBudgetPolicies",
            row_kind: "SloErrorBudgetPolicyTier",
            sql_rows: r#"SELECT DISTINCT r."_id", COALESCE(r."name", '') FROM "ServiceLevelObjectiveErrorBudgetPolicyTier" r WHERE r."serviceLevelObjectiveId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL ORDER BY 2 ASC LIMIT $3 OFFSET $4"#,
            sql_count: r#"SELECT COUNT(DISTINCT r."_id") FROM "ServiceLevelObjectiveErrorBudgetPolicyTier" r WHERE r."serviceLevelObjectiveId" = ANY($1::uuid[]) AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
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

/// `GET /used-by/{recordKind}/{recordId}` (`UsedByAPI.ts`, #14411).
pub(super) async fn get_used_by_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path((record_kind, record_id)): Path<(String, String)>,
) -> Result<Response, DomainError> {
    let specs =
        used_by_specs_for_kind(record_kind.trim()).ok_or_else(used_by_unknown_kind_error)?;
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
        let ids = vec![parsed_id];
        for spec in specs {
            let count: i64 = sqlx::query_scalar(spec.sql_count)
                .bind(&ids)
                .bind(pid)
                .fetch_one(pool)
                .await
                .unwrap_or(0);
            let rows: Vec<(Uuid, String)> = if count > 0 {
                sqlx::query_as(spec.sql_rows)
                    .bind(&ids)
                    .bind(pid)
                    .bind(USED_BY_PREVIEW_ROW_COUNT as i64)
                    .bind(0_i64)
                    .fetch_all(pool)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let rows_json: Vec<Value> = rows
                .into_iter()
                .map(
                    |(id, name)| json!({ "id": id.to_string().to_ascii_lowercase(), "name": name }),
                )
                .collect();
            groups.push(json!({
                "relation": spec.relation,
                "rowKind": spec.row_kind,
                "count": count,
                "hiddenCount": 0,
                "rows": rows_json,
            }));
        }
    }
    Ok(no_cache_json(json!({
        "recordKind": record_kind.trim(),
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
    let specs =
        used_by_specs_for_kind(record_kind.trim()).ok_or_else(used_by_unknown_kind_error)?;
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

    let (count, rows_json) = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let ids = vec![parsed_id];
        let count: i64 = sqlx::query_scalar(spec.sql_count)
            .bind(&ids)
            .bind(pid)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
        let rows: Vec<(Uuid, String)> = sqlx::query_as(spec.sql_rows)
            .bind(&ids)
            .bind(pid)
            .bind(limit as i64)
            .bind(skip as i64)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
        let mapped: Vec<Value> = rows
            .into_iter()
            .map(|(id, name)| json!({ "id": id.to_string().to_ascii_lowercase(), "name": name }))
            .collect();
        (count, mapped)
    } else {
        (0, Vec::new())
    };

    Ok(no_cache_json(json!({
        "relation": spec.relation,
        "rowKind": spec.row_kind,
        "count": count,
        "hiddenCount": 0,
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
    let specs =
        used_by_specs_for_kind(record_kind.trim()).ok_or_else(used_by_unknown_kind_error)?;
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
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        for spec in specs.iter().filter(|s| !s.is_one_record_only) {
            let count: i64 = sqlx::query_scalar(spec.sql_count)
                .bind(&ids)
                .bind(pid)
                .fetch_one(pool)
                .await
                .unwrap_or(0);
            groups.push(json!({
                "relation": spec.relation,
                "rowKind": spec.row_kind,
                "count": count,
                "hiddenCount": 0,
            }));
        }
    }
    Ok(no_cache_json(json!({
        "recordKind": record_kind.trim(),
        "recordCount": ids.len(),
        "groups": groups,
    })))
}
