use super::*;

// ============================================================================
// 5, 6, 7. Merge, Unmerge, Merge-Split (`TelemetryExceptionMerge.ts`)
// ============================================================================

/// What the audit log's entries for one merge or unmerge write at once
/// (`AUDIT_LOG_ENTRIES_AT_ONCE`).
pub(super) const AUDIT_LOG_ENTRIES_AT_ONCE: usize = 10;

/// The column a merge or an unmerge changes, as the audit log records it.
pub(super) const MERGED_INTO_COLUMN: &str = "mergedIntoTelemetryExceptionId";

/// One exception a merge or an unmerge moved (Node's `ExceptionMergedIntoChange`): the exception
/// it was merged into before and after, none for none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MergedIntoChange {
    pub(super) project_id: String,
    pub(super) telemetry_exception_id: String,
    pub(super) from: Option<String>,
    pub(super) to: Option<String>,
}

impl MergedIntoChange {
    pub(super) fn of_moved(moved: &MovedException) -> Self {
        Self {
            project_id: moved.project_id.clone(),
            telemetry_exception_id: moved.telemetry_exception_id.clone(),
            from: moved.from.clone(),
            to: Some(moved.to.clone()),
        }
    }
}

/// The project's audit log, once a merge or an unmerge has committed (Node's
/// `TelemetryExceptionMerge.recordInAuditLog`): an Update entry for each exception it moved, by
/// the person who asked, with the exception it was merged into before and after - its id, or
/// none. A merge enters each exception merged, and each that came along with it; an unmerge,
/// the one taken out. The statements are raw SQL, so the database's audit hook never sees them,
/// and only OneUptime writes the column: it is named to be recorded in these entries alone.
/// When it was merged and by whom are the entry's own time and actor, and nothing the merge moved
/// in the counts is recorded. Like every audit write, it never fails the merge it records.
pub(super) async fn record_merges_in_audit_log(
    state: &AnalyticsApiState,
    caller: &CallerContext,
    changes: &[MergedIntoChange],
) {
    let Some(audit_log) = state.audit_log() else {
        return;
    };
    let props = interaction_props_for_caller(caller);
    let (actor_type, actor_id) = props.actor_attribution();
    let id_or_none = |id: &Option<String>| id.clone().map_or(Value::Null, Value::String);
    for at_once in changes.chunks(AUDIT_LOG_ENTRIES_AT_ONCE) {
        futures::future::join_all(at_once.iter().map(|change| {
            audit_log.record_update(AuditUpdate {
                event: AuditEvent {
                    table_name: "TelemetryException".to_string(),
                    operation: "update".to_string(),
                    record_id: change.telemetry_exception_id.clone(),
                    tenant_id: Some(change.project_id.clone()),
                    user_id: props.user_id.clone(),
                    actor_type: actor_type.to_string(),
                    actor_id: actor_id.clone(),
                    api_key_name: props.api_key_name.clone(),
                    mcp_client_name: props.mcp_client_name.clone(),
                    workflow_name: props.workflow_name.clone(),
                },
                before: Map::from_iter([(
                    MERGED_INTO_COLUMN.to_string(),
                    id_or_none(&change.from),
                )]),
                after: Map::from_iter([(MERGED_INTO_COLUMN.to_string(), id_or_none(&change.to))]),
                include_columns: vec![MERGED_INTO_COLUMN.to_string()],
            })
        }))
        .await;
    }
}

pub(super) async fn execute_merge(
    state: &AnalyticsApiState,
    caller: &CallerContext,
    project_id: &str,
    service_filter: &TelemetryServiceFilter,
    survivor_id: &str,
    merged_ids: &[String],
) -> Result<Value, AnalyticsApiError> {
    let pool = require_pg_pool(state)?;
    let user_id = caller.user_id.as_deref();
    if merged_ids.is_empty() {
        return Err(AnalyticsApiError::BadData(
            "Name the exceptions to merge".to_string(),
        ));
    }
    if merged_ids
        .iter()
        .any(|id| id.eq_ignore_ascii_case(survivor_id))
    {
        return Err(AnalyticsApiError::BadData(
            "An exception cannot be merged into itself".to_string(),
        ));
    }

    let mut all_ids = Vec::with_capacity(merged_ids.len() + 1);
    all_ids.push(survivor_id.to_string());
    all_ids.extend(merged_ids.iter().cloned());

    // Pre-check readability/editability under project and service scope.
    let pre_rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id"::text, "primaryEntityId"::text, "formerFingerprintOfTelemetryExceptionId"::text
           FROM "TelemetryException"
           WHERE "projectId" = $1::uuid
             AND "_id" = ANY($2::uuid[])
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&all_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    for required_id in &all_ids {
        let Some((_, entity_id, former)) = pre_rows
            .iter()
            .find(|(id, _, _)| id.eq_ignore_ascii_case(required_id))
        else {
            return Err(AnalyticsApiError::NotAuthorized(
                "You do not have permission to edit one of these exceptions, or it does not exist."
                    .to_string(),
            ));
        };
        if !service_allowed(service_filter, entity_id) {
            return Err(AnalyticsApiError::NotAuthorized(
                "You do not have permission to edit one of these exceptions, or it does not exist."
                    .to_string(),
            ));
        }
        if former.is_some() {
            return Err(AnalyticsApiError::BadData(
                "A former fingerprint row cannot be merged directly.".to_string(),
            ));
        }
    }

    let result = merge_exceptions(pool, survivor_id, merged_ids, MergeActor::person(user_id))
        .await
        .map_err(|err| match err {
            ExceptionMergeError::Refused(message) => AnalyticsApiError::BadData(message),
            ExceptionMergeError::Database(err) => AnalyticsApiError::Internal(err.to_string()),
        })?;
    // Each exception merged, and each that came along with it, by the person who asked.
    let changes: Vec<MergedIntoChange> = result
        .moved
        .iter()
        .map(MergedIntoChange::of_moved)
        .collect();
    record_merges_in_audit_log(state, caller, &changes).await;

    Ok(json!({
        "telemetryExceptionId": result.telemetry_exception_id,
        "merged": result
            .merged
            .iter()
            .map(|entry| json!({
                "telemetryExceptionId": entry.telemetry_exception_id,
                "outcome": entry.outcome.as_str(),
            }))
            .collect::<Vec<_>>(),
    }))
}

pub(super) async fn exception_merge(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(id): Path<String>,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let survivor_id = parse_uuid_param(&id, "Telemetry Exception ID")?;
    let (caller, project_id, scope) = authorize_guarded_caller(
        &headers,
        Some(&raw_body),
        "ExceptionItemV3",
        "Invalid Project ID",
    )
    .await?;
    require_exception_write(&caller)?;
    require_pg_pool(&state)?;
    let safe = copy_safe_json_value(&raw_body);
    let body = safe.as_object().cloned().unwrap_or_default();

    let merged_ids = parse_uuid_array(
        &body,
        "mergedTelemetryExceptionIds",
        MAX_EXCEPTIONS_MERGED_AT_ONCE,
        false,
    )?;
    let service_filter = scope.to_service_filter(None, None);
    let result = execute_merge(
        &state,
        &caller,
        &project_id,
        &service_filter,
        &survivor_id,
        &merged_ids,
    )
    .await?;
    Ok((StatusCode::OK, Json(result)).into_response())
}

#[derive(Debug, Clone)]
pub(super) struct ExceptionSeen {
    pub(super) first_seen_at: Option<DateTime<Utc>>,
    pub(super) last_seen_at: Option<DateTime<Utc>>,
    pub(super) first_seen_in_release: Option<String>,
    pub(super) last_seen_in_release: Option<String>,
}

pub(super) async fn read_survivor_own_seen(
    state: &AnalyticsApiState,
    project_id: &str,
    primary_entity_id: &str,
    fingerprint: &str,
) -> Option<ExceptionSeen> {
    let mut stmt = Statement::from_sql(
        "SELECT count() AS occurrences, \
         toUnixTimestamp64Milli(min(time)) AS firstSeenAt, \
         toUnixTimestamp64Milli(max(time)) AS lastSeenAt, \
         argMin(release, time) AS firstSeenInRelease, \
         argMax(release, time) AS lastSeenInRelease \
         FROM ",
    );
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".ExceptionItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND primaryEntityId = ");
    stmt.push_param(ChParamType::String, primary_entity_id.to_string());
    stmt.push_sql(" AND fingerprint = ");
    stmt.push_text_param(fingerprint, ParamOptions::plain());
    stmt.push_sql(" AND retentionDate >= now() AND duplicateOf = ''");

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
        .ok()?;
    let obj = rows.first()?.as_object()?;
    if json_to_u64(obj.get("occurrences")) == 0 {
        return None;
    }
    let first_ms = json_to_i64(obj.get("firstSeenAt"));
    let last_ms = json_to_i64(obj.get("lastSeenAt"));
    Some(ExceptionSeen {
        first_seen_at: first_ms.and_then(DateTime::from_timestamp_millis),
        last_seen_at: last_ms.and_then(DateTime::from_timestamp_millis),
        first_seen_in_release: obj
            .get("firstSeenInRelease")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        last_seen_in_release: obj
            .get("lastSeenInRelease")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
    })
}

pub(super) fn recompute_survivor_seen_after_unmerge(
    survivor: &LockedExceptionRow,
    remaining_members: &[&LockedExceptionRow],
    own_seen: Option<&ExceptionSeen>,
) -> ExceptionSeen {
    let mut first_seen_at = own_seen.and_then(|o| o.first_seen_at);
    let mut last_seen_at = own_seen.and_then(|o| o.last_seen_at);
    let mut first_rel = own_seen.and_then(|o| o.first_seen_in_release.clone());
    let mut last_rel = own_seen.and_then(|o| o.last_seen_in_release.clone());

    for m in remaining_members {
        if let Some(f) = m.first_seen_at {
            if first_seen_at.is_none_or(|cur| f < cur) {
                first_seen_at = Some(f);
                if let Some(ref r) = m.first_seen_in_release {
                    if !r.is_empty() {
                        first_rel = Some(r.clone());
                    }
                }
            }
        }
        if let Some(l) = m.last_seen_at {
            if last_seen_at.is_none_or(|cur| l > cur) {
                last_seen_at = Some(l);
                if let Some(ref r) = m.last_seen_in_release {
                    if !r.is_empty() {
                        last_rel = Some(r.clone());
                    }
                }
            }
        }
    }

    ExceptionSeen {
        first_seen_at: first_seen_at.or(survivor.first_seen_at),
        last_seen_at: last_seen_at.or(survivor.last_seen_at),
        first_seen_in_release: first_rel.or_else(|| survivor.first_seen_in_release.clone()),
        last_seen_in_release: last_rel.or_else(|| survivor.last_seen_in_release.clone()),
    }
}

async fn apply_unmerge_updates(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    locked_merged: &LockedExceptionRow,
    actual_survivor_id: &str,
    rows: &[LockedExceptionRow],
    own_seen: Option<&ExceptionSeen>,
) -> Result<(), AnalyticsApiError> {
    let former_fps: Vec<&LockedExceptionRow> = rows
        .iter()
        .filter(|r| {
            same_id(
                r.former_fingerprint_of_id.as_deref(),
                Some(&locked_merged.id),
            ) && same_id(r.merged_into_id.as_deref(), Some(actual_survivor_id))
        })
        .collect();

    let mut leaving_count = locked_merged.occurance_count.max(0);
    let mut former_ids = Vec::with_capacity(former_fps.len());
    let mut came_back = ExceptionTakeIn::default();
    for f in &former_fps {
        leaving_count = leaving_count.saturating_add(f.occurance_count.max(0));
        former_ids.push(f.id.clone());
        came_back.fold_row(f);
    }

    if let Some(locked_survivor) = rows
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(actual_survivor_id))
    {
        let remaining_members: Vec<&LockedExceptionRow> = rows
            .iter()
            .filter(|r| {
                same_id(r.merged_into_id.as_deref(), Some(&locked_survivor.id))
                    && !r.id.eq_ignore_ascii_case(&locked_merged.id)
                    && !former_ids.iter().any(|fid| fid.eq_ignore_ascii_case(&r.id))
            })
            .collect();
        let seen =
            recompute_survivor_seen_after_unmerge(locked_survivor, &remaining_members, own_seen);
        sqlx::query(
            r#"UPDATE "TelemetryException"
               SET "occuranceCount" = GREATEST(0, COALESCE("occuranceCount", 0) - $1),
                   "firstSeenAt" = $3::timestamptz,
                   "lastSeenAt" = $4::timestamptz,
                   "firstSeenInRelease" = $5::text,
                   "lastSeenInRelease" = $6::text,
                   "updatedAt" = now()
               WHERE "_id" = $2::uuid"#,
        )
        .bind(leaving_count)
        .bind(&locked_survivor.id)
        .bind(seen.first_seen_at)
        .bind(seen.last_seen_at)
        .bind(&seen.first_seen_in_release)
        .bind(&seen.last_seen_in_release)
        .execute(&mut **tx)
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;
    } else {
        sqlx::query(
            r#"UPDATE "TelemetryException"
               SET "occuranceCount" = GREATEST(0, COALESCE("occuranceCount", 0) - $1),
                   "updatedAt" = now()
               WHERE "_id" = $2::uuid"#,
        )
        .bind(leaving_count)
        .bind(actual_survivor_id)
        .execute(&mut **tx)
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;
    }

    sqlx::query(
        r#"UPDATE "TelemetryException"
           SET "mergedIntoTelemetryExceptionId" = NULL,
               "mergedAt" = NULL,
               "mergedByUserId" = NULL,
               "updatedAt" = now()
           WHERE "_id" = $1::uuid"#,
    )
    .bind(&locked_merged.id)
    .execute(&mut **tx)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    if !former_ids.is_empty() {
        sqlx::query(
            r#"UPDATE "TelemetryException"
               SET "mergedIntoTelemetryExceptionId" = $1::uuid,
                   "updatedAt" = now()
               WHERE "_id" = ANY($2::uuid[])"#,
        )
        .bind(&locked_merged.id)
        .bind(&former_ids)
        .execute(&mut **tx)
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

        let first_rel = came_back.first_seen_in_release.as_deref().unwrap_or("");
        let last_rel = came_back.last_seen_in_release.as_deref().unwrap_or("");
        sqlx::query(
            r#"UPDATE "TelemetryException"
               SET "occuranceCount" = COALESCE("occuranceCount", 0) + $1,
                   "firstSeenInRelease" = CASE
                     WHEN $2::text <> '' AND ("firstSeenAt" IS NULL OR ($3::timestamptz IS NOT NULL AND $3::timestamptz < "firstSeenAt"))
                       THEN $2::text
                     ELSE "firstSeenInRelease"
                   END,
                   "lastSeenInRelease" = CASE
                     WHEN $4::text <> '' AND ("lastSeenAt" IS NULL OR ($5::timestamptz IS NOT NULL AND $5::timestamptz > "lastSeenAt"))
                       THEN $4::text
                     ELSE "lastSeenInRelease"
                   END,
                   "firstSeenAt" = LEAST("firstSeenAt", $3::timestamptz),
                   "lastSeenAt" = GREATEST("lastSeenAt", $5::timestamptz),
                   "unhandled" = COALESCE("unhandled", false) OR $6::boolean,
                   "updatedAt" = now()
               WHERE "_id" = $7::uuid"#,
        )
        .bind(came_back.occurance_count)
        .bind(first_rel)
        .bind(came_back.first_seen_at)
        .bind(last_rel)
        .bind(came_back.last_seen_at)
        .bind(came_back.unhandled)
        .bind(&locked_merged.id)
        .execute(&mut **tx)
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;
    }

    Ok(())
}

pub(super) async fn exception_unmerge(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(id): Path<String>,
) -> Result<Response, AnalyticsApiError> {
    let merged_id = parse_uuid_param(&id, "Telemetry Exception ID")?;
    let (caller, project_id, scope) =
        authorize_guarded_caller(&headers, None, "ExceptionItemV3", "Invalid Project ID").await?;
    require_exception_write(&caller)?;
    let pool = require_pg_pool(&state)?;
    let service_filter = scope.to_service_filter(None, None);

    let merged_info: Option<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id"::text,
                  "primaryEntityId"::text,
                  "mergedIntoTelemetryExceptionId"::text,
                  "formerFingerprintOfTelemetryExceptionId"::text
           FROM "TelemetryException"
           WHERE "_id" = $1::uuid
             AND "projectId" = $2::uuid
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(&merged_id)
    .bind(&project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    let Some((canonical_merged_id, merged_entity_id, survivor_id_opt, former_of)) = merged_info
    else {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to edit this exception, or it does not exist.".to_string(),
        ));
    };
    if !service_allowed(&service_filter, &merged_entity_id) {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to edit this exception, or it does not exist.".to_string(),
        ));
    }
    if former_of.is_some() {
        return Err(AnalyticsApiError::BadData(
            "A former fingerprint row cannot be unmerged directly.".to_string(),
        ));
    }
    let Some(survivor_id) = survivor_id_opt else {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "telemetryExceptionId": canonical_merged_id,
                "unmergedFromTelemetryExceptionId": Value::Null,
                "outcome": "not-merged",
            })),
        )
            .into_response());
    };

    let survivor_info: Option<(String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id"::text, "primaryEntityId"::text, "fingerprint"
           FROM "TelemetryException"
           WHERE "_id" = $1::uuid
             AND "projectId" = $2::uuid
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(&survivor_id)
    .bind(&project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    let Some((_, survivor_entity_id, survivor_fp)) = survivor_info else {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to edit the exception this one was merged into."
                .to_string(),
        ));
    };
    if !service_allowed(&service_filter, &survivor_entity_id) {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to edit the exception this one was merged into."
                .to_string(),
        ));
    }

    // Read survivor's own seen range from ClickHouse BEFORE acquiring the PG lock.
    let own_seen = if let Some(ref fp) = survivor_fp {
        read_survivor_own_seen(&state, &project_id, &survivor_entity_id, fp).await
    } else {
        None
    };

    let mut tx = pool
        .begin()
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    let lock_sql = format!(
        r#"{LOCKED_ROW_SELECT}
           WHERE ("_id" = ANY($1::uuid[])
               OR "mergedIntoTelemetryExceptionId" = ANY($2::uuid[])
               OR "formerFingerprintOfTelemetryExceptionId" = ANY($3::uuid[]))
             AND "deletedAt" IS NULL
           ORDER BY "projectId", "primaryEntityId", "fingerprint"
           FOR UPDATE"#
    );
    let rows: Vec<LockedExceptionRow> = sqlx::query_as(sqlx::AssertSqlSafe(lock_sql))
        .bind(vec![canonical_merged_id.clone(), survivor_id.clone()])
        .bind(vec![survivor_id.clone()])
        .bind(vec![canonical_merged_id.clone()])
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    let Some(locked_merged) = rows
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(&canonical_merged_id))
        .cloned()
    else {
        tx.rollback().await.ok();
        return Ok((
            StatusCode::OK,
            Json(json!({
                "telemetryExceptionId": canonical_merged_id,
                "unmergedFromTelemetryExceptionId": Value::Null,
                "outcome": "not-merged",
            })),
        )
            .into_response());
    };
    let Some(actual_survivor_id) = locked_merged.merged_into_id.clone() else {
        tx.rollback().await.ok();
        return Ok((
            StatusCode::OK,
            Json(json!({
                "telemetryExceptionId": locked_merged.id,
                "unmergedFromTelemetryExceptionId": Value::Null,
                "outcome": "not-merged",
            })),
        )
            .into_response());
    };

    apply_unmerge_updates(
        &mut tx,
        &locked_merged,
        &actual_survivor_id,
        &rows,
        own_seen.as_ref(),
    )
    .await?;

    tx.commit()
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    // On the survivor: the other was unmerged from it. On the one taken out: it was unmerged
    // from the survivor, which tells OneUptime never to merge it back on its own
    // (`TelemetryExceptionSplitHeal`).
    let actor = MergeActor::person(caller.user_id.as_deref());
    record_exception_activity(
        pool,
        &locked_merged.project_id,
        &actual_survivor_id,
        "Unmerged",
        &actor,
        Some(&locked_merged.id),
    )
    .await;
    record_exception_activity(
        pool,
        &locked_merged.project_id,
        &locked_merged.id,
        "UnmergedFrom",
        &actor,
        Some(&actual_survivor_id),
    )
    .await;
    // The one taken out, by the person who asked.
    record_merges_in_audit_log(
        &state,
        &caller,
        &[MergedIntoChange {
            project_id: locked_merged.project_id.clone(),
            telemetry_exception_id: locked_merged.id.clone(),
            from: Some(actual_survivor_id.clone()),
            to: None,
        }],
    )
    .await;

    Ok((
        StatusCode::OK,
        Json(json!({
            "telemetryExceptionId": locked_merged.id,
            "unmergedFromTelemetryExceptionId": actual_survivor_id,
            "outcome": "unmerged",
        })),
    )
        .into_response())
}

pub(super) async fn exception_merge_split(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(id): Path<String>,
) -> Result<Response, AnalyticsApiError> {
    let split_id = parse_uuid_param(&id, "Telemetry Exception ID")?;
    let (caller, project_id, scope) =
        authorize_guarded_caller(&headers, None, "ExceptionItemV3", "Invalid Project ID").await?;
    require_exception_write(&caller)?;
    let pool = require_pg_pool(&state)?;
    let service_filter = scope.to_service_filter(None, None);

    let split_row: Option<MergeSplitSourceTuple> = sqlx::query_as(
        r#"SELECT "_id"::text,
                  "primaryEntityId"::text,
                  "splitFromTelemetryExceptionId"::text,
                  "mergedIntoTelemetryExceptionId"::text,
                  "firstSeenAt"
           FROM "TelemetryException"
           WHERE "_id" = $1::uuid
             AND "projectId" = $2::uuid
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(&split_id)
    .bind(&project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    let Some((canonical_split_id, split_entity_id, split_from_opt, split_merged_into, split_first)) =
        split_row
    else {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to edit this exception, or it does not exist.".to_string(),
        ));
    };
    if !service_allowed(&service_filter, &split_entity_id) {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to edit this exception, or it does not exist.".to_string(),
        ));
    }

    let Some(split_from_id) = split_from_opt else {
        return Err(AnalyticsApiError::BadData(
            "No scrub rule split this exception from another one.".to_string(),
        ));
    };

    let mut other = fetch_merge_split_target(pool, &project_id, &split_from_id).await?;
    if let Some((_, ref ent, ref other_merged, _)) = other {
        if !service_allowed(&service_filter, ent) {
            other = None;
        } else if same_id(other_merged.as_deref(), Some(&canonical_split_id)) {
            return Ok((
                StatusCode::OK,
                Json(json!({
                    "telemetryExceptionId": canonical_split_id,
                    "merged": [{
                        "telemetryExceptionId": split_from_id,
                        "outcome": "already-merged",
                    }],
                })),
            )
                .into_response());
        } else if let Some(redirect_id) = other_merged.clone() {
            let redirected = fetch_merge_split_target(pool, &project_id, &redirect_id).await?;
            other = redirected.filter(|(_, ent, _, _)| service_allowed(&service_filter, ent));
        }
    }

    let Some((other_id, _, _, other_first)) = other else {
        return Err(AnalyticsApiError::NotAuthorized(
            "You do not have permission to edit the exception this one was split from, or it no longer exists."
                .to_string(),
        ));
    };

    if same_id(split_merged_into.as_deref(), Some(&other_id)) {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "telemetryExceptionId": other_id,
                "merged": [{
                    "telemetryExceptionId": canonical_split_id,
                    "outcome": "already-merged",
                }],
            })),
        )
            .into_response());
    }

    // Older by `firstSeenAt` survives (`TelemetryExceptionMerge.olderOf`).
    let split_is_older = match (other_first, split_first) {
        (Some(o), Some(s)) => s < o,
        _ => false,
    };
    let (survivor, merged) = if split_is_older {
        (canonical_split_id, other_id)
    } else {
        (other_id, canonical_split_id)
    };

    let result = execute_merge(
        &state,
        &caller,
        &project_id,
        &service_filter,
        &survivor,
        &[merged],
    )
    .await?;
    Ok((StatusCode::OK, Json(result)).into_response())
}

pub(super) async fn fetch_merge_split_target(
    pool: &PgPool,
    project_id: &str,
    target_id: &str,
) -> Result<Option<(String, String, Option<String>, Option<DateTime<Utc>>)>, AnalyticsApiError> {
    sqlx::query_as::<_, (String, String, Option<String>, Option<DateTime<Utc>>)>(
        r#"SELECT "_id"::text,
                  "primaryEntityId"::text,
                  "mergedIntoTelemetryExceptionId"::text,
                  "firstSeenAt"
           FROM "TelemetryException"
           WHERE "_id" = $1::uuid
             AND "projectId" = $2::uuid
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(target_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AnalyticsApiError::Internal(e.to_string()))
}

// ============================================================================
// 8. POST /telemetry-exception/dashboard-summary (pure SQL, NO AI)
// ============================================================================

#[derive(Debug)]
pub(super) struct DashboardExceptionRow {
    pub(super) id: String,
    pub(super) message: Option<String>,
    pub(super) exception_type: Option<String>,
    pub(super) fingerprint: Option<String>,
    pub(super) is_resolved: bool,
    pub(super) is_archived: bool,
    pub(super) occurance_count: i32,
    pub(super) last_seen_at: Option<DateTime<Utc>>,
    pub(super) first_seen_at: Option<DateTime<Utc>>,
    pub(super) environment: Option<String>,
    pub(super) primary_entity_id: String,
    pub(super) primary_entity_type: Option<String>,
}

impl<'r> FromRow<'r, PgRow> for DashboardExceptionRow {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            message: row.try_get("message")?,
            exception_type: row.try_get("exceptionType")?,
            fingerprint: row.try_get("fingerprint")?,
            is_resolved: row.try_get("isResolved")?,
            is_archived: row.try_get("isArchived")?,
            occurance_count: row.try_get("occuranceCount")?,
            last_seen_at: row.try_get("lastSeenAt")?,
            first_seen_at: row.try_get("firstSeenAt")?,
            environment: row.try_get("environment")?,
            primary_entity_id: row.try_get("primaryEntityId")?,
            primary_entity_type: row.try_get("primaryEntityType")?,
        })
    }
}

impl DashboardExceptionRow {
    pub(super) fn to_wire_json(&self) -> Value {
        let mut m = Map::new();
        m.insert(
            "_id".into(),
            json!({ "_type": "ObjectID", "value": self.id }),
        );
        m.insert("message".into(), json!(self.message));
        m.insert("exceptionType".into(), json!(self.exception_type));
        m.insert("fingerprint".into(), json!(self.fingerprint));
        m.insert("isResolved".into(), json!(self.is_resolved));
        m.insert("isArchived".into(), json!(self.is_archived));
        m.insert("occuranceCount".into(), json!(self.occurance_count));
        m.insert(
            "lastSeenAt".into(),
            match self.last_seen_at {
                Some(dt) => json!({ "_type": "DateTime", "value": iso_utc(dt) }),
                None => Value::Null,
            },
        );
        m.insert(
            "firstSeenAt".into(),
            match self.first_seen_at {
                Some(dt) => json!({ "_type": "DateTime", "value": iso_utc(dt) }),
                None => Value::Null,
            },
        );
        m.insert("environment".into(), json!(self.environment));
        m.insert(
            "primaryEntityId".into(),
            json!({ "_type": "ObjectID", "value": self.primary_entity_id }),
        );
        m.insert("primaryEntityType".into(), json!(self.primary_entity_type));
        Value::Object(m)
    }
}

/// Pure-SQL `POST /telemetry-exception/dashboard-summary` handler matching Node's
/// `TelemetryExceptionAPI.getDashboardSummary` (counts, top 10 unresolved, 5 most recent
/// unresolved, and per-service `GROUP BY` summary). Zero AI calls.
pub async fn exception_dashboard_summary(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    raw_body: Option<Json<Value>>,
) -> Result<Response, AnalyticsApiError> {
    let body_opt = raw_body.map(|Json(v)| v);
    let (_caller, project_id, scope) = authorize_guarded_caller(
        &headers,
        body_opt.as_ref(),
        "ExceptionItemV3",
        "Project ID is required",
    )
    .await?;
    let pool = require_pg_pool(&state)?;
    let service_filter = scope.to_service_filter(None, None);

    // 1. Counts by state (unresolved, resolved, archived) excluding merged/former rows.
    let mut count_qb: QueryBuilder<Postgres> = QueryBuilder::new(
        r#"SELECT
             COUNT(*) FILTER (WHERE "isResolved" = false AND "isArchived" = false)::bigint AS unresolved_count,
             COUNT(*) FILTER (WHERE "isResolved" = true AND "isArchived" = false)::bigint AS resolved_count,
             COUNT(*) FILTER (WHERE "isArchived" = true)::bigint AS archived_count
           FROM "TelemetryException"
           WHERE "projectId" = "#,
    );
    count_qb.push_bind(&project_id);
    count_qb.push(
        r#"::uuid
           AND "mergedIntoTelemetryExceptionId" IS NULL
           AND "formerFingerprintOfTelemetryExceptionId" IS NULL
           AND "deletedAt" IS NULL"#,
    );
    push_pg_service_filter(&mut count_qb, r#""primaryEntityId""#, &service_filter);

    let (unresolved_count, resolved_count, archived_count): (i64, i64, i64) = count_qb
        .build_query_as()
        .fetch_one(pool)
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    // 2. Top 10 unresolved unarchived by occuranceCount DESC.
    let mut top_qb: QueryBuilder<Postgres> = QueryBuilder::new(
        r#"SELECT "_id"::text AS "id",
                  "message",
                  "exceptionType",
                  "fingerprint",
                  "isResolved",
                  "isArchived",
                  COALESCE("occuranceCount", 0)::int AS "occuranceCount",
                  "lastSeenAt",
                  "firstSeenAt",
                  "environment",
                  "primaryEntityId"::text AS "primaryEntityId",
                  "primaryEntityType"
           FROM "TelemetryException"
           WHERE "projectId" = "#,
    );
    top_qb.push_bind(&project_id);
    top_qb.push(
        r#"::uuid
           AND "isResolved" = false
           AND "isArchived" = false
           AND "mergedIntoTelemetryExceptionId" IS NULL
           AND "formerFingerprintOfTelemetryExceptionId" IS NULL
           AND "deletedAt" IS NULL"#,
    );
    push_pg_service_filter(&mut top_qb, r#""primaryEntityId""#, &service_filter);
    top_qb.push(r#" ORDER BY "occuranceCount" DESC, "lastSeenAt" DESC NULLS LAST LIMIT 10"#);

    let top_rows: Vec<DashboardExceptionRow> = top_qb
        .build_query_as()
        .fetch_all(pool)
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    // 3. 5 most recent unresolved unarchived by lastSeenAt DESC.
    let mut recent_qb: QueryBuilder<Postgres> = QueryBuilder::new(
        r#"SELECT "_id"::text AS "id",
                  "message",
                  "exceptionType",
                  "fingerprint",
                  "isResolved",
                  "isArchived",
                  COALESCE("occuranceCount", 0)::int AS "occuranceCount",
                  "lastSeenAt",
                  "firstSeenAt",
                  "environment",
                  "primaryEntityId"::text AS "primaryEntityId",
                  "primaryEntityType"
           FROM "TelemetryException"
           WHERE "projectId" = "#,
    );
    recent_qb.push_bind(&project_id);
    recent_qb.push(
        r#"::uuid
           AND "isResolved" = false
           AND "isArchived" = false
           AND "mergedIntoTelemetryExceptionId" IS NULL
           AND "formerFingerprintOfTelemetryExceptionId" IS NULL
           AND "deletedAt" IS NULL"#,
    );
    push_pg_service_filter(&mut recent_qb, r#""primaryEntityId""#, &service_filter);
    recent_qb.push(r#" ORDER BY "lastSeenAt" DESC NULLS LAST LIMIT 5"#);

    let recent_rows: Vec<DashboardExceptionRow> = recent_qb
        .build_query_as()
        .fetch_all(pool)
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    // 4. Per-service GROUP BY aggregation for unresolved unarchived exceptions.
    let mut svc_qb: QueryBuilder<Postgres> = QueryBuilder::new(
        r#"SELECT "primaryEntityId"::text AS "primaryEntityId",
                  "primaryEntityType",
                  COUNT(*)::bigint AS "unresolvedCount",
                  COALESCE(SUM("occuranceCount"), 0)::bigint AS "totalOccurrences"
           FROM "TelemetryException"
           WHERE "projectId" = "#,
    );
    svc_qb.push_bind(&project_id);
    svc_qb.push(
        r#"::uuid
           AND "isResolved" = false
           AND "isArchived" = false
           AND "mergedIntoTelemetryExceptionId" IS NULL
           AND "formerFingerprintOfTelemetryExceptionId" IS NULL
           AND "deletedAt" IS NULL"#,
    );
    push_pg_service_filter(&mut svc_qb, r#""primaryEntityId""#, &service_filter);
    svc_qb.push(
        r#" GROUP BY "primaryEntityId", "primaryEntityType"
            ORDER BY "totalOccurrences" DESC, "unresolvedCount" DESC"#,
    );

    let svc_rows: Vec<(String, Option<String>, i64, i64)> = svc_qb
        .build_query_as()
        .fetch_all(pool)
        .await
        .map_err(|e| AnalyticsApiError::Internal(e.to_string()))?;

    let top_json: Vec<Value> = top_rows
        .iter()
        .map(DashboardExceptionRow::to_wire_json)
        .collect();
    let recent_json: Vec<Value> = recent_rows
        .iter()
        .map(DashboardExceptionRow::to_wire_json)
        .collect();
    let service_summaries: Vec<Value> = svc_rows
        .into_iter()
        .map(|(entity_id, entity_type, unresolved, occurrences)| {
            json!({
                "primaryEntityId": entity_id,
                "primaryEntityType": entity_type,
                "unresolvedCount": unresolved,
                "totalOccurrences": occurrences,
            })
        })
        .collect();

    Ok((
        StatusCode::OK,
        Json(json!({
            "unresolvedCount": unresolved_count,
            "resolvedCount": resolved_count,
            "archivedCount": archived_count,
            "topExceptions": top_json,
            "recentExceptions": recent_json,
            "serviceSummaries": service_summaries,
        })),
    )
        .into_response())
}
