//! `UsedBy` RBAC-enforcing evaluator and HTTP route handlers (`UsedByAPI.ts`,
//! `UsedByService.ts`, `#6813`, `#14411`, `#16345`, `#16381`).

use super::names_impact::{
    extract_row_text, is_read_refusal, pg_service_for_read, read_visible_rows_by_ids,
    USED_BY_BULK_MAX_RECORDS, USED_BY_MAX_PAGE_SIZE, USED_BY_PAGE_SIZE, USED_BY_PREVIEW_ROW_COUNT,
    USED_BY_TARGET_NOT_FOUND_MESSAGE,
};
use super::used_by_catalog::{
    used_by_specs_for_kind, used_by_target_table, used_by_unknown_kind_error, DetailKind,
    MemberQuery, MemberSpec, UsedByRelationSpec,
};
use super::*;
use ou_db_pg::rule_emptied_limits::lists_of;

/// An ID as a text names it.
const ID_IN_TEXT: &str = "[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}";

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

/// Upcoming or in-progress `ScheduledMaintenanceState` IDs (`ScheduledMaintenanceStartUtil`):
/// states at or after `MIN(scheduled.order)` and strictly before `MIN(ended/resolved.order)`,
/// excluding ended, resolved, and pre-scheduled draft states.
async fn upcoming_or_ongoing_maintenance_state_ids(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, DomainError> {
    sqlx::query_scalar(
        r#"WITH bounds AS (
             SELECT
               MIN(CASE WHEN COALESCE("isScheduledState", false) THEN "order" END) AS sched_ord,
               MIN(CASE WHEN COALESCE("isOngoingState", false) THEN "order" END) AS ongoing_ord,
               MIN(CASE WHEN COALESCE("isEndedState", false) OR COALESCE("isResolvedState", false) THEN "order" END) AS over_ord
             FROM "ScheduledMaintenanceState"
             WHERE "projectId" = $1 AND "deletedAt" IS NULL
           )
           SELECT s."_id"
           FROM "ScheduledMaintenanceState" s, bounds b
           WHERE s."projectId" = $1
             AND s."deletedAt" IS NULL
             AND COALESCE(s."isEndedState", false) = false
             AND COALESCE(s."isResolvedState", false) = false
             AND (b.over_ord IS NULL OR s."order" IS NULL OR s."order" < b.over_ord)
             AND (
               COALESCE(s."isScheduledState", false)
               OR COALESCE(s."isOngoingState", false)
               OR (COALESCE(b.sched_ord, b.ongoing_ord) IS NOT NULL AND s."order" >= COALESCE(b.sched_ord, b.ongoing_ord))
             )"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))
}

/// The condition that leaves out what is archived, of a table whose records can be.
fn not_archived(row_table: &PgTableDescriptor) -> &'static str {
    match find_column(row_table, "isArchived") {
        Some(_) => r#" AND COALESCE(t."isArchived", false) = false"#,
        None => "",
    }
}

async fn fetch_member_matching_ids(
    ctx: &UsedByEvalContext<'_>,
    member: &MemberSpec,
    row_table: &'static PgTableDescriptor,
    target_ids: &[Uuid],
) -> Result<Vec<Uuid>, DomainError> {
    if target_ids.is_empty() {
        return Ok(Vec::new());
    }
    let archived_filter = not_archived(row_table);
    let tbl_sql =
        quote_table_ident(member.row_table).map_err(|e| DomainError::Internal(e.to_string()))?;

    let sql = match member.query {
        MemberQuery::M2mJoin {
            join_table,
            owner_col,
            ref_col,
        } => {
            let jt =
                quote_table_ident(join_table).map_err(|e| DomainError::Internal(e.to_string()))?;
            let oc = quote_ident(owner_col).map_err(|e| DomainError::Internal(e.to_string()))?;
            let rc = quote_ident(ref_col).map_err(|e| DomainError::Internal(e.to_string()))?;
            format!(
                r#"SELECT DISTINCT t."_id"
                   FROM {jt} j
                   JOIN {tbl_sql} t ON t."_id" = j.{oc}
                   WHERE j.{rc} = ANY($1::uuid[])
                     AND t."projectId" = $2
                     AND t."deletedAt" IS NULL{archived_filter}"#
            )
        }
        MemberQuery::MonitorRule => {
            let lists = lists_of(member.row_table);
            let list = lists.into_iter().find(|list| list.list == "monitors");
            let list = list.ok_or_else(|| {
                DomainError::Internal(format!("{} names no monitors", member.row_table))
            })?;
            let jt = quote_table_ident(list.join_table)
                .map_err(|e| DomainError::Internal(e.to_string()))?;
            let oc =
                quote_ident(&list.rule_column).map_err(|e| DomainError::Internal(e.to_string()))?;
            // Its list, where it goes by its settings, or its conditions.
            format!(
                r#"SELECT t."_id"
                   FROM {tbl_sql} t
                   WHERE t."projectId" = $2
                     AND t."deletedAt" IS NULL{archived_filter}
                     AND (
                       EXISTS (
                         SELECT 1 FROM {jt} j
                         WHERE j.{oc} = t."_id" AND j."monitorId" = ANY($1::uuid[])
                       ) OR EXISTS (
                         SELECT 1 FROM regexp_matches(t."criteria"::text, '{ID_IN_TEXT}', 'g') AS named
                         WHERE named[1]::uuid = ANY($1::uuid[])
                       )
                     )"#
            )
        }
        MemberQuery::AnyM2mJoin(joins) => {
            let mut clauses = Vec::with_capacity(joins.len());
            for (join_table, owner_col, ref_col) in joins {
                let jt = quote_table_ident(join_table)
                    .map_err(|e| DomainError::Internal(e.to_string()))?;
                let oc =
                    quote_ident(owner_col).map_err(|e| DomainError::Internal(e.to_string()))?;
                let rc = quote_ident(ref_col).map_err(|e| DomainError::Internal(e.to_string()))?;
                clauses.push(format!(
                    r#"SELECT j.{oc} AS rid FROM {jt} j WHERE j.{rc} = ANY($1::uuid[])"#
                ));
            }
            let union_sql = clauses.join(" UNION ");
            format!(
                r#"SELECT DISTINCT t."_id"
                   FROM ({union_sql}) refs
                   JOIN {tbl_sql} t ON t."_id" = refs.rid
                   WHERE t."projectId" = $2
                     AND t."deletedAt" IS NULL{archived_filter}"#
            )
        }
        MemberQuery::OwnerTeam {
            join_table,
            owner_col,
        } => {
            let jt =
                quote_table_ident(join_table).map_err(|e| DomainError::Internal(e.to_string()))?;
            let oc = quote_ident(owner_col).map_err(|e| DomainError::Internal(e.to_string()))?;
            format!(
                r#"SELECT DISTINCT t."_id"
                   FROM {jt} ot
                   JOIN {tbl_sql} t ON t."_id" = ot.{oc}
                   WHERE ot."teamId" = ANY($1::uuid[])
                     AND ot."projectId" = $2
                     AND ot."deletedAt" IS NULL
                     AND t."projectId" = $2
                     AND t."deletedAt" IS NULL{archived_filter}"#
            )
        }
        MemberQuery::DirectFk { fk_col } => {
            let fc = quote_ident(fk_col).map_err(|e| DomainError::Internal(e.to_string()))?;
            format!(
                r#"SELECT DISTINCT t."_id"
                   FROM {tbl_sql} t
                   WHERE t.{fc} = ANY($1::uuid[])
                     AND t."projectId" = $2
                     AND t."deletedAt" IS NULL{archived_filter}"#
            )
        }
        MemberQuery::JsonContains { json_col } => {
            let jc = quote_ident(json_col).map_err(|e| DomainError::Internal(e.to_string()))?;
            // Each text is read once, and the IDs it names are looked up among the records asked
            // about. To look for one record after the other in it takes minutes for a selection.
            format!(
                r#"SELECT DISTINCT t."_id"
                   FROM {tbl_sql} t
                   WHERE t."projectId" = $2
                     AND t."deletedAt" IS NULL{archived_filter}
                     AND EXISTS (
                       SELECT 1 FROM regexp_matches(t.{jc}::text, '{ID_IN_TEXT}', 'g') AS named
                       WHERE named[1]::uuid = ANY($1::uuid[])
                     )"#
            )
        }
        MemberQuery::EscalationJoin {
            join_table,
            ref_col,
        } => {
            let jt =
                quote_table_ident(join_table).map_err(|e| DomainError::Internal(e.to_string()))?;
            let rc = quote_ident(ref_col).map_err(|e| DomainError::Internal(e.to_string()))?;
            format!(
                r#"SELECT DISTINCT t."_id"
                   FROM {jt} j
                   JOIN {tbl_sql} t ON t."_id" = j."onCallDutyPolicyId"
                   WHERE j.{rc} = ANY($1::uuid[])
                     AND j."projectId" = $2
                     AND j."deletedAt" IS NULL
                     AND t."projectId" = $2
                     AND t."deletedAt" IS NULL{archived_filter}"#
            )
        }
        MemberQuery::MonitorStatusPages => r#"SELECT DISTINCT sp."_id"
               FROM "StatusPageResource" spr
               JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId"
               WHERE spr."projectId" = $2
                 AND spr."deletedAt" IS NULL
                 AND sp."projectId" = $2
                 AND sp."deletedAt" IS NULL
                 AND COALESCE(sp."isArchived", false) = false
                 AND (
                   spr."monitorId" = ANY($1::uuid[])
                   OR spr."monitorGroupId" IN (
                     SELECT mgr."monitorGroupId"
                     FROM "MonitorGroupResource" mgr
                     WHERE mgr."monitorId" = ANY($1::uuid[])
                       AND mgr."projectId" = $2
                       AND mgr."deletedAt" IS NULL
                       AND mgr."monitorGroupId" IS NOT NULL
                   )
                 )"#
        .to_string(),
        MemberQuery::MonitorGroups => r#"SELECT DISTINCT mg."_id"
               FROM "MonitorGroupResource" mgr
               JOIN "MonitorGroup" mg ON mg."_id" = mgr."monitorGroupId"
               WHERE mgr."monitorId" = ANY($1::uuid[])
                 AND mgr."projectId" = $2
                 AND mgr."deletedAt" IS NULL
                 AND mg."projectId" = $2
                 AND mg."deletedAt" IS NULL"#
            .to_string(),
        MemberQuery::MonitorScheduledMaintenance => {
            let state_ids = upcoming_or_ongoing_maintenance_state_ids(ctx.pool, ctx.pid).await?;
            if state_ids.is_empty() {
                return Ok(Vec::new());
            }
            return sqlx::query_scalar(
                r#"SELECT DISTINCT sm."_id"
                   FROM "ScheduledMaintenanceMonitor" smm
                   JOIN "ScheduledMaintenance" sm ON sm."_id" = smm."scheduledMaintenanceId"
                   WHERE smm."monitorId" = ANY($1::uuid[])
                     AND sm."projectId" = $2
                     AND sm."deletedAt" IS NULL
                     AND sm."currentScheduledMaintenanceStateId" = ANY($3::uuid[])"#,
            )
            .bind(target_ids)
            .bind(ctx.pid)
            .bind(&state_ids)
            .fetch_all(ctx.pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()));
        }
        MemberQuery::ServiceSlos => r#"SELECT DISTINCT slo."_id"
               FROM "MonitorService" ms
               JOIN "Monitor" m ON m."_id" = ms."monitorId"
               JOIN "ServiceLevelObjectiveMonitor" slom ON slom."monitorId" = m."_id"
               JOIN "ServiceLevelObjective" slo ON slo."_id" = slom."serviceLevelObjectiveId"
               WHERE ms."serviceId" = ANY($1::uuid[])
                 AND m."projectId" = $2
                 AND m."deletedAt" IS NULL
                 AND COALESCE(m."isArchived", false) = false
                 AND slo."projectId" = $2
                 AND slo."deletedAt" IS NULL
                 AND COALESCE(slo."isArchived", false) = false"#
            .to_string(),
        MemberQuery::StatusPageOpenIncidents => {
            return fetch_status_page_open_incidents(ctx, target_ids).await;
        }
        MemberQuery::StatusPageMaintenance => {
            let state_ids = upcoming_or_ongoing_maintenance_state_ids(ctx.pool, ctx.pid).await?;
            if state_ids.is_empty() {
                return Ok(Vec::new());
            }
            return sqlx::query_scalar(
                r#"SELECT DISTINCT sm."_id"
                   FROM "ScheduledMaintenanceStatusPage" smsp
                   JOIN "StatusPage" sp ON sp."_id" = smsp."statusPageId"
                   JOIN "ScheduledMaintenance" sm ON sm."_id" = smsp."scheduledMaintenanceId"
                   WHERE smsp."statusPageId" = ANY($1::uuid[])
                     AND sp."projectId" = $2
                     AND sp."deletedAt" IS NULL
                     AND COALESCE(sp."showScheduledMaintenanceEventsOnStatusPage", false) = true
                     AND sm."projectId" = $2
                     AND sm."deletedAt" IS NULL
                     AND COALESCE(sm."isVisibleOnStatusPage", false) = true
                     AND (sm."publishOnStatusPageAt" IS NULL OR sm."publishOnStatusPageAt" <= NOW())
                     AND sm."currentScheduledMaintenanceStateId" = ANY($3::uuid[])"#,
            )
            .bind(target_ids)
            .bind(ctx.pid)
            .bind(&state_ids)
            .fetch_all(ctx.pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()));
        }
        MemberQuery::MonitorGroupStatusPages => r#"SELECT DISTINCT sp."_id"
               FROM "StatusPageResource" spr
               JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId"
               WHERE spr."monitorGroupId" = ANY($1::uuid[])
                 AND spr."projectId" = $2
                 AND spr."deletedAt" IS NULL
                 AND sp."projectId" = $2
                 AND sp."deletedAt" IS NULL
                 AND COALESCE(sp."isArchived", false) = false"#
            .to_string(),
        MemberQuery::MonitorGroupSlos => r#"SELECT DISTINCT slo."_id"
               FROM "MonitorGroupResource" mgr
               JOIN "ServiceLevelObjectiveMonitor" slom ON slom."monitorId" = mgr."monitorId"
               JOIN "ServiceLevelObjective" slo ON slo."_id" = slom."serviceLevelObjectiveId"
               WHERE mgr."monitorGroupId" = ANY($1::uuid[])
                 AND mgr."projectId" = $2
                 AND mgr."deletedAt" IS NULL
                 AND slo."projectId" = $2
                 AND slo."deletedAt" IS NULL
                 AND COALESCE(slo."isArchived", false) = false"#
            .to_string(),
    };
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(target_ids)
        .bind(ctx.pid)
        .fetch_all(ctx.pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))
}

async fn fetch_status_page_open_incidents(
    ctx: &UsedByEvalContext<'_>,
    target_ids: &[Uuid],
) -> Result<Vec<Uuid>, DomainError> {
    let [status_page_id] = target_ids else {
        return Ok(Vec::new());
    };
    let sp_flags: Option<(bool, bool)> = sqlx::query_as(
        r#"SELECT COALESCE("showIncidentsOnStatusPage", false),
                  COALESCE("onlyShowScopedIncidents", false)
           FROM "StatusPage"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(status_page_id)
    .bind(ctx.pid)
    .fetch_optional(ctx.pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    let Some((show_incidents, only_scoped)) = sp_flags else {
        return Ok(Vec::new());
    };
    if !show_incidents {
        return Ok(Vec::new());
    }
    sqlx::query_scalar(
        r#"WITH sp_monitors AS (
             SELECT spr."monitorId" AS mid
             FROM "StatusPageResource" spr
             WHERE spr."statusPageId" = $1
               AND spr."projectId" = $2
               AND spr."deletedAt" IS NULL
               AND spr."monitorId" IS NOT NULL
             UNION
             SELECT mgr."monitorId" AS mid
             FROM "StatusPageResource" spr
             JOIN "MonitorGroupResource" mgr
               ON mgr."monitorGroupId" = spr."monitorGroupId"
              AND mgr."projectId" = $2
              AND mgr."deletedAt" IS NULL
             WHERE spr."statusPageId" = $1
               AND spr."projectId" = $2
               AND spr."deletedAt" IS NULL
               AND spr."monitorGroupId" IS NOT NULL
               AND mgr."monitorId" IS NOT NULL
           ),
           resolved_bound AS (
             SELECT MIN("order") AS min_ord
             FROM "IncidentState"
             WHERE "projectId" = $2
               AND "deletedAt" IS NULL
               AND "isResolvedState" = true
               AND "order" IS NOT NULL
           )
           SELECT DISTINCT i."_id"
           FROM "Incident" i
           JOIN "IncidentMonitor" im ON im."incidentId" = i."_id"
           JOIN sp_monitors spm ON spm.mid = im."monitorId"
           JOIN "IncidentState" st
             ON st."_id" = i."currentIncidentStateId"
            AND st."deletedAt" IS NULL
           CROSS JOIN resolved_bound rb
           WHERE i."projectId" = $2
             AND i."deletedAt" IS NULL
             AND COALESCE(i."isVisibleOnStatusPage", false) = true
             AND (i."isPrivate" IS NOT TRUE)
             AND COALESCE(st."isResolvedState", false) = false
             AND NOT COALESCE(st."order" >= rb.min_ord, false)
             AND (
               CASE
                 WHEN $3::boolean THEN
                   COALESCE(i."isScopedToStatusPages", false) = true
                   AND EXISTS (
                     SELECT 1 FROM "IncidentStatusPage" isp
                     WHERE isp."incidentId" = i."_id" AND isp."statusPageId" = $1
                   )
                 ELSE
                   COALESCE(i."isScopedToStatusPages", false) = false
                   OR EXISTS (
                     SELECT 1 FROM "IncidentStatusPage" isp
                     WHERE isp."incidentId" = i."_id" AND isp."statusPageId" = $1
                   )
               END
             )"#,
    )
    .bind(status_page_id)
    .bind(ctx.pid)
    .bind(only_scoped)
    .fetch_all(ctx.pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))
}

async fn load_escalation_rule_details(
    ctx: &UsedByEvalContext<'_>,
    detail: DetailKind,
    target_ids: &[Uuid],
    policy_ids: &[Uuid],
) -> Result<HashMap<String, String>, DomainError> {
    let (join_table, ref_col) = match detail {
        DetailKind::None => return Ok(HashMap::new()),
        DetailKind::ScheduleEscalationRules => (
            "OnCallDutyPolicyEscalationRuleSchedule",
            "onCallDutyPolicyScheduleId",
        ),
        DetailKind::TeamEscalationRules => ("OnCallDutyPolicyEscalationRuleTeam", "teamId"),
    };
    if target_ids.is_empty() || policy_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let Some(rule_table) = find_table("OnCallDutyPolicyEscalationRule") else {
        return Ok(HashMap::new());
    };
    let jt = quote_table_ident(join_table).map_err(|e| DomainError::Internal(e.to_string()))?;
    let rc = quote_ident(ref_col).map_err(|e| DomainError::Internal(e.to_string()))?;
    let sql = format!(
        r#"SELECT j."onCallDutyPolicyId", j."onCallDutyPolicyEscalationRuleId"
           FROM {jt} j
           WHERE j."projectId" = $1
             AND j."deletedAt" IS NULL
             AND j.{rc} = ANY($2::uuid[])
             AND j."onCallDutyPolicyId" = ANY($3::uuid[])
             AND j."onCallDutyPolicyEscalationRuleId" IS NOT NULL"#
    );
    let links: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(ctx.pid)
        .bind(target_ids)
        .bind(policy_ids)
        .fetch_all(ctx.pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    if links.is_empty() {
        return Ok(HashMap::new());
    }
    let rule_ids: Vec<Uuid> = links
        .iter()
        .map(|(_, rid)| *rid)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("name".to_string(), Value::Bool(true)),
        ("order".to_string(), Value::Bool(true)),
    ]);
    let readable_rules = match read_visible_rows_by_ids(
        ctx.service,
        rule_table,
        ctx.project_id,
        &rule_ids,
        &select,
        ctx.caller_props,
    )
    .await
    {
        Ok(map) => map,
        Err(ref err) if is_read_refusal(err) => return Ok(HashMap::new()),
        Err(err) => return Err(err.into()),
    };

    let mut rules_by_policy: HashMap<String, Vec<(i64, String)>> = HashMap::new();
    for (policy_id, rule_id) in links {
        let Some(rule_row) = readable_rules.get(&rule_id.to_string().to_ascii_lowercase()) else {
            continue;
        };
        let name = extract_row_text(rule_row, "name");
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let order = rule_row.get("order").and_then(Value::as_i64).unwrap_or(0);
        let entry = rules_by_policy
            .entry(policy_id.to_string().to_ascii_lowercase())
            .or_default();
        if !entry.iter().any(|(_, existing)| existing == name) {
            entry.push((order, name.to_string()));
        }
    }

    let mut out = HashMap::new();
    for (policy_id, mut list) in rules_by_policy {
        list.sort_by_key(|(order, _)| *order);
        let joined = list
            .into_iter()
            .map(|(_, name)| name)
            .collect::<Vec<_>>()
            .join(", ");
        if !joined.is_empty() {
            out.insert(policy_id, joined);
        }
    }
    Ok(out)
}

struct EvaluatedMember {
    spec: MemberSpec,
    row_table: &'static PgTableDescriptor,
    matching_ids: Vec<Uuid>,
    count: u64,
    hidden_count: u64,
}

async fn count_member(
    ctx: &UsedByEvalContext<'_>,
    member: MemberSpec,
    target_ids: &[Uuid],
) -> Result<EvaluatedMember, DomainError> {
    let row_table = find_table(member.row_table).ok_or_else(|| {
        DomainError::Internal(format!(
            "UsedBy table '{}' missing from schema.",
            member.row_table
        ))
    })?;
    let matching_ids = fetch_member_matching_ids(ctx, &member, row_table, target_ids).await?;
    let total = matching_ids.len() as u64;
    if total == 0 {
        return Ok(EvaluatedMember {
            spec: member,
            row_table,
            matching_ids,
            count: 0,
            hidden_count: 0,
        });
    }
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
        .count_by(row_table, query, None, ctx.caller_props, false)
        .await
    {
        Ok(res) => res.count.min(total),
        Err(ref err) if is_read_refusal(err) => 0,
        Err(err) => return Err(err.into()),
    };
    Ok(EvaluatedMember {
        spec: member,
        row_table,
        matching_ids,
        count: visible,
        hidden_count: total.saturating_sub(visible),
    })
}

async fn find_member_rows(
    ctx: &UsedByEvalContext<'_>,
    member: &EvaluatedMember,
    target_ids: &[Uuid],
    is_family: bool,
    skip: usize,
    limit: usize,
) -> Result<Vec<Value>, DomainError> {
    if limit == 0 || member.count <= skip as u64 {
        return Ok(Vec::new());
    }
    let id_values: Vec<Value> = member
        .matching_ids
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

    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert(member.spec.name_col.to_string(), Value::Bool(true));
    if let Some(col) = member.spec.number_col {
        select.insert(col.to_string(), Value::Bool(true));
    }
    if let Some((col, _)) = member.spec.row_kind_by_col {
        select.insert(col.to_string(), Value::Bool(true));
    }
    if let Some(col) = member.spec.link_id_col {
        select.insert(col.to_string(), Value::Bool(true));
    }
    if let Some((col, _)) = member.spec.off_when {
        select.insert(col.to_string(), Value::Bool(true));
    }

    let sort_col = member.spec.sort_col.unwrap_or(member.spec.name_col);
    let sort_dir = if member.spec.sort_desc { "DESC" } else { "ASC" };
    let mut sort = Map::new();
    sort.insert(sort_col.to_string(), Value::String(sort_dir.to_string()));

    let found_rows = match ctx
        .service
        .find_by(
            member.row_table,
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
        Ok(found) => found.rows,
        Err(ref err) if is_read_refusal(err) => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };

    let row_uuids: Vec<Uuid> = found_rows
        .iter()
        .filter_map(|r| extract_row_uuid(r.get("_id")).and_then(|s| Uuid::parse_str(&s).ok()))
        .collect();
    let details =
        load_escalation_rule_details(ctx, member.spec.detail, target_ids, &row_uuids).await?;

    let mut out = Vec::with_capacity(found_rows.len());
    for row in found_rows {
        let Some(id_lower) = extract_row_uuid(row.get("_id")) else {
            continue;
        };
        let mut obj = Map::new();
        obj.insert("id".to_string(), Value::String(id_lower.clone()));
        obj.insert(
            "name".to_string(),
            Value::String(extract_row_text(&row, member.spec.name_col)),
        );
        if let Some(num_col) = member.spec.number_col {
            let num = extract_row_text(&row, num_col);
            if !num.is_empty() {
                obj.insert("number".to_string(), Value::String(num));
            }
        }
        if let Some(detail) = details.get(&id_lower) {
            obj.insert("detail".to_string(), Value::String(detail.clone()));
        }
        let resolved_row_kind = member
            .spec
            .row_kind_by_col
            .and_then(|(col, map)| {
                let raw = extract_row_text(&row, col);
                map.iter().find(|(k, _)| *k == raw).map(|(_, kind)| *kind)
            })
            .unwrap_or(member.spec.row_kind);
        if is_family {
            obj.insert(
                "rowKind".to_string(),
                Value::String(resolved_row_kind.to_string()),
            );
        }
        if let Some(link_col) = member.spec.link_id_col {
            if let Some(link_id) = extract_row_uuid(row.get(link_col)) {
                obj.insert("linkId".to_string(), Value::String(link_id));
            }
        }
        if let Some((off_col, off_val)) = member.spec.off_when {
            if row.get(off_col).and_then(Value::as_bool) == Some(off_val) {
                obj.insert("isOff".to_string(), Value::Bool(true));
            }
        }
        out.push(Value::Object(obj));
    }
    Ok(out)
}

async fn evaluate_relation(
    ctx: &UsedByEvalContext<'_>,
    spec: &UsedByRelationSpec,
    target_ids: &[Uuid],
    page: Option<(usize, usize)>,
) -> Result<(u64, u64, Option<Vec<Value>>, Vec<Value>), DomainError> {
    let mut evaluated = Vec::with_capacity(spec.members.len());
    let mut total_count = 0u64;
    let mut total_hidden = 0u64;
    let mut parts = Vec::new();

    for &member in spec.members {
        let ev = count_member(ctx, member, target_ids).await?;
        total_count = total_count.saturating_add(ev.count);
        total_hidden = total_hidden.saturating_add(ev.hidden_count);
        if spec.is_family && ev.count.saturating_add(ev.hidden_count) > 0 {
            parts.push(json!({
                "rowKind": ev.spec.row_kind,
                "count": ev.count,
                "hiddenCount": ev.hidden_count,
            }));
        }
        evaluated.push(ev);
    }

    let mut rows_json = Vec::new();
    if let Some((mut to_skip, mut left)) = page {
        for ev in &evaluated {
            if left == 0 {
                break;
            }
            if ev.count == 0 {
                continue;
            }
            let ev_count = usize::try_from(ev.count).unwrap_or(usize::MAX);
            if to_skip >= ev_count {
                to_skip -= ev_count;
                continue;
            }
            let take = left.min(ev_count - to_skip);
            let fetched =
                find_member_rows(ctx, ev, target_ids, spec.is_family, to_skip, take).await?;
            rows_json.extend(fetched);
            left = left.saturating_sub(take);
            to_skip = 0;
        }
    }

    Ok((
        total_count,
        total_hidden,
        spec.is_family.then_some(parts),
        rows_json,
    ))
}

/// `GET /used-by/{recordKind}/{recordId}` (`UsedByAPI.ts`, `#14411`, `#16345`, `#16381`).
pub(super) async fn get_used_by_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path((record_kind, record_id)): Path<(String, String)>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let kind = record_kind.trim();
    let specs = used_by_specs_for_kind(kind).ok_or_else(used_by_unknown_kind_error)?;
    let target_table = used_by_target_table(kind).ok_or_else(used_by_unknown_kind_error)?;
    let parsed_id = Uuid::parse_str(record_id.trim()).map_err(|_| {
        DomainError::BadData(
            "The record's ID is missing or is not an ID. Open the record's page again and retry."
                .to_string(),
        )
    })?;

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
            let (count, hidden_count, parts, rows_json) =
                evaluate_relation(&ctx, spec, &ids, Some((0, USED_BY_PREVIEW_ROW_COUNT))).await?;
            let mut group = Map::new();
            group.insert("relation".to_string(), json!(spec.relation));
            group.insert("rowKind".to_string(), json!(spec.row_kind));
            group.insert("count".to_string(), json!(count));
            group.insert("hiddenCount".to_string(), json!(hidden_count));
            group.insert("rows".to_string(), Value::Array(rows_json));
            if let Some(parts) = parts {
                group.insert("parts".to_string(), Value::Array(parts));
            }
            groups.push(Value::Object(group));
        }
    }
    Ok(no_cache_json(json!({
        "recordKind": kind,
        "recordId": parsed_id.to_string().to_ascii_lowercase(),
        "groups": groups,
    })))
}

/// `GET /used-by/{recordKind}/{recordId}/{relation}` (`UsedByAPI.ts`, `#14411`, `#16345`, `#16381`).
pub(super) async fn get_used_by_relation_page(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path((record_kind, record_id, relation)): Path<(String, String, String)>,
) -> Result<Response, DomainError> {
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
        let (count, hidden_count, _, rows_json) =
            evaluate_relation(&ctx, spec, &ids, Some((skip, limit))).await?;
        (count, hidden_count, rows_json)
    } else {
        (0, 0, Vec::new())
    };

    Ok(no_cache_json(json!({
        "recordKind": kind,
        "recordId": parsed_id.to_string().to_ascii_lowercase(),
        "relation": spec.relation,
        "rowKind": spec.row_kind,
        "count": count,
        "hiddenCount": hidden_count,
        "skip": skip,
        "limit": limit,
        "pageStart": skip,
        "pageSize": limit,
        "rows": rows_json,
    })))
}

/// `POST /used-by/{recordKind}` (`UsedByAPI.ts`, `#14411`, `#16345`, `#16381`).
pub(super) async fn get_used_by_bulk_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    Path(record_kind): Path<String>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let auth_body = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|value| value.as_object().cloned());
    let props = authenticate(&state, &headers, HashMap::new(), qp, auth_body).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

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
            let (count, hidden_count, parts) = if readable_ids.is_empty() {
                (0, 0, spec.is_family.then_some(Vec::new()))
            } else {
                let (c, h, p, _) = evaluate_relation(&ctx, spec, &readable_ids, None).await?;
                (c, h, p)
            };
            let mut group = Map::new();
            group.insert("relation".to_string(), json!(spec.relation));
            group.insert("rowKind".to_string(), json!(spec.row_kind));
            group.insert("count".to_string(), json!(count));
            group.insert("hiddenCount".to_string(), json!(hidden_count));
            if let Some(parts) = parts {
                group.insert("parts".to_string(), Value::Array(parts));
            }
            groups.push(Value::Object(group));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn used_by_routes_require_authentication_before_validating_params() {
        let store: Arc<dyn crate::state::CoreStore> =
            Arc::new(crate::state::InMemoryCoreStore::new());
        let project_id = Uuid::new_v4().to_string();
        let resolver = ou_base_api::InMemoryAuthResolver::new("used-by-secret");
        resolver.add_project(ou_base_api::ProjectAuthState {
            project_id: project_id.clone(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let auth: Arc<dyn ou_base_api::AuthResolver> = Arc::new(resolver);
        let state = Arc::new(CoreDomainState::with_in_memory_providers(
            crate::state::CoreDomainConfig::default(),
            auth,
            store,
        ));
        let mut with_tenant = HeaderMap::new();
        if let Ok(value) = axum::http::HeaderValue::from_str(&project_id) {
            with_tenant.insert("tenantid", value);
        }

        for headers in [HeaderMap::new(), with_tenant] {
            let summary = get_used_by_summary(
                State(Arc::clone(&state)),
                headers.clone(),
                Query(HashMap::new()),
                Path(("not-a-kind".to_string(), "not-a-uuid".to_string())),
            )
            .await;
            assert!(
                matches!(summary, Err(DomainError::NotAuthenticated(_))),
                "expected 401 on summary, got {summary:?}"
            );

            let page = get_used_by_relation_page(
                State(Arc::clone(&state)),
                headers.clone(),
                Query(HashMap::new()),
                Path((
                    "not-a-kind".to_string(),
                    "not-a-uuid".to_string(),
                    "BadRelation".to_string(),
                )),
            )
            .await;
            assert!(
                matches!(page, Err(DomainError::NotAuthenticated(_))),
                "expected 401 on relation page, got {page:?}"
            );

            let bulk = get_used_by_bulk_summary(
                State(Arc::clone(&state)),
                headers,
                Query(HashMap::new()),
                Path("not-a-kind".to_string()),
                Bytes::from_static(b"{not-json"),
            )
            .await;
            assert!(
                matches!(bulk, Err(DomainError::NotAuthenticated(_))),
                "expected 401 on bulk summary, got {bulk:?}"
            );
        }
    }
}
