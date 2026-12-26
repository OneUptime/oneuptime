//! Record snapshot loading, rule criteria evaluation, and responder policy attachment.

use super::*;
use crate::rules::{columns_match, conditions_hold, hydrate_monitor_infos, OWNERS_FIELD};

pub(super) async fn load_record_snapshot(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<RecordSnapshot>, DomainError> {
    let sql = format!(
        r#"SELECT "title", "description", "{sev}" AS severity_id,
                  "createdByUserId", "createdByActorType"
           FROM "{table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        sev = spec.severity_col,
        table = spec.record_table,
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    let Some(row) = row else {
        return Ok(None);
    };

    let title: String = row
        .try_get::<Option<String>, _>("title")
        .map_err(pg_err("record_on_call"))?
        .unwrap_or_default();
    let description: String = row
        .try_get::<Option<String>, _>("description")
        .map_err(pg_err("record_on_call"))?
        .unwrap_or_default();
    let severity_id: Option<Uuid> = row
        .try_get("severity_id")
        .map_err(pg_err("record_on_call"))?;
    let created_by_user_id: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
    let created_by_actor_type: Option<String> = row.try_get("createdByActorType").ok().flatten();
    let is_created_by_person = created_by_user_id.is_some()
        && !matches!(
            created_by_actor_type.as_deref(),
            Some("System" | "Monitor" | "Probe" | "ApiKey" | "Workflow")
        );

    let label_sql = format!(
        r#"SELECT "labelId" FROM "{join}" WHERE "{rec_col}" = $1"#,
        join = spec.record_label_join,
        rec_col = spec.join_record_col,
    );
    let label_ids: HashSet<Uuid> =
        sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(label_sql.as_str()))
            .bind(record_id)
            .fetch_all(pool)
            .await
            .map_err(pg_err("record_on_call"))?
            .into_iter()
            .collect();

    let monitors = match spec.kind {
        TriggeredRecordKind::Incident => load_incident_monitors(pool, record_id).await?,
        TriggeredRecordKind::Alert => load_alert_monitors(pool, record_id).await?,
        _ => Vec::new(),
    };
    let owner_ids = match spec.kind {
        TriggeredRecordKind::Alert => Some(load_alert_owner_ids(pool, record_id).await?),
        _ => None,
    };

    Ok(Some(RecordSnapshot {
        title,
        description,
        severity_id,
        is_created_by_person,
        label_ids,
        monitors,
        owner_ids,
    }))
}

/// The people and teams that own an alert, as its owner rows name them: a member of an owning team
/// is no owner by being in it (`WorkspaceRecordOwners`).
async fn load_alert_owner_ids(pool: &PgPool, alert_id: Uuid) -> Result<Vec<String>, DomainError> {
    sqlx::query_scalar(
        r#"SELECT "userId"::text FROM "AlertOwnerUser" WHERE "alertId" = $1 AND "deletedAt" IS NULL
           UNION ALL
           SELECT "teamId"::text FROM "AlertOwnerTeam" WHERE "alertId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))
}

async fn load_incident_monitors(
    pool: &PgPool,
    incident_id: Uuid,
) -> Result<Vec<MonitorRuleInfo>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT m."_id", m."name", m."description", m."monitorType"
           FROM "IncidentMonitor" im
           JOIN "Monitor" m ON m."_id" = im."monitorId" AND m."deletedAt" IS NULL
           WHERE im."incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))?;
    hydrate_monitor_infos(pool, rows).await
}

async fn load_alert_monitors(
    pool: &PgPool,
    alert_id: Uuid,
) -> Result<Vec<MonitorRuleInfo>, DomainError> {
    let rows = sqlx::query(
        r#"SELECT m."_id", m."name", m."description", m."monitorType"
           FROM "Alert" a
           JOIN "Monitor" m ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
           WHERE a."_id" = $1 AND a."deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))?;
    hydrate_monitor_infos(pool, rows).await
}

pub(super) async fn load_attached_policy_ids(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    record_id: Uuid,
) -> Result<Vec<Uuid>, DomainError> {
    let sql = format!(
        r#"SELECT "onCallDutyPolicyId"
           FROM "{join}"
           WHERE "{rec_col}" = $1
           ORDER BY "onCallDutyPolicyId" ASC"#,
        join = spec.join_table,
        rec_col = spec.join_record_col,
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))
}

/// The policies that the grouping rule of the episode `episode_id` names; none for an episode that
/// no rule opened.
pub(super) async fn load_grouping_rule_policy_ids(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    episode_id: Uuid,
) -> Result<HashSet<Uuid>, DomainError> {
    let (rule_policies, rule_col) = match spec.kind {
        TriggeredRecordKind::IncidentEpisode => (
            "IncidentGroupingRuleOnCallDutyPolicy",
            "incidentGroupingRuleId",
        ),
        TriggeredRecordKind::AlertEpisode => {
            ("AlertGroupingRuleOnCallDutyPolicy", "alertGroupingRuleId")
        }
        TriggeredRecordKind::Incident
        | TriggeredRecordKind::Alert
        | TriggeredRecordKind::TestPage => return Ok(HashSet::new()),
    };
    let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT policy."onCallDutyPolicyId"
           FROM "{episodes}" episode
           JOIN "{rule_policies}" policy ON policy."{rule_col}" = episode."{rule_col}"
           WHERE episode."_id" = $1"#,
        episodes = spec.record_table,
    )))
    .bind(episode_id)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))?;
    Ok(ids.into_iter().collect())
}

/// The project's enabled on-call rules, newest first as Node reads them, each with the policies it
/// names that are the project's.
pub(super) async fn load_enabled_on_call_rules(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    project_id: Uuid,
) -> Result<Vec<LoadedOnCallRule>, DomainError> {
    let monitor_cols = if spec.rule_monitor_join.is_some() {
        r#", r."monitorNamePattern", r."monitorDescriptionPattern""#
    } else {
        r#", NULL::text AS "monitorNamePattern", NULL::text AS "monitorDescriptionPattern""#
    };
    let sql = format!(
        r#"SELECT r."_id",
                  r."name",
                  r."pageAs",
                  r."whenToPage",
                  r."aiHoldTimeInMinutes",
                  r."criteria",
                  r."{title_pat}" AS "titlePattern",
                  r."{desc_pat}" AS "descPattern"
                  {monitor_cols}
           FROM "{rule_table}" r
           WHERE r."projectId" = $1
             AND r."deletedAt" IS NULL
             AND r."isEnabled" = TRUE
           ORDER BY r."createdAt" DESC, r."_id" ASC"#,
        title_pat = spec.title_pattern_col,
        desc_pat = spec.desc_pattern_col,
        rule_table = spec.rule_table,
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let mut rule_ids: Vec<Uuid> = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(row.try_get("_id").map_err(pg_err("record_on_call"))?);
    }

    let policies_by_rule = load_policies_by_rule(
        pool,
        spec.rule_policy_join,
        spec.rule_fk_col,
        project_id,
        &rule_ids,
    )
    .await?;
    let severities_by_rule = load_rule_uuid_join_set(
        pool,
        spec.rule_severity_join,
        spec.rule_fk_col,
        spec.severity_col,
        &rule_ids,
    )
    .await?;
    let labels_by_rule = load_rule_uuid_join_set(
        pool,
        spec.rule_label_join,
        spec.rule_fk_col,
        "labelId",
        &rule_ids,
    )
    .await?;
    let monitors_by_rule = match spec.rule_monitor_join {
        Some(join_table) => {
            load_rule_uuid_join_set(pool, join_table, spec.rule_fk_col, "monitorId", &rule_ids)
                .await?
        }
        None => HashMap::new(),
    };
    let monitor_labels_by_rule = match spec.rule_monitor_label_join {
        Some(join_table) => {
            load_rule_uuid_join_set(pool, join_table, spec.rule_fk_col, "labelId", &rule_ids)
                .await?
        }
        None => HashMap::new(),
    };

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(pg_err("record_on_call"))?;
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .map_err(pg_err("record_on_call"))?
            .unwrap_or_default();
        let page_as: Option<String> = row.try_get("pageAs").map_err(pg_err("record_on_call"))?;
        let page_as_observers = page_as
            .as_deref()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("Observers"));
        let when_to_page: String = row
            .try_get::<Option<String>, _>("whenToPage")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Right Away".to_string());
        let ai_hold_time_in_minutes: Option<i32> =
            row.try_get("aiHoldTimeInMinutes").ok().flatten();
        let criteria: Option<Value> = row.try_get("criteria").map_err(pg_err("record_on_call"))?;
        let title_pattern: Option<String> = row
            .try_get::<Option<String>, _>("titlePattern")
            .map_err(pg_err("record_on_call"))?
            .filter(|s| !s.trim().is_empty());
        let description_pattern: Option<String> = row
            .try_get::<Option<String>, _>("descPattern")
            .map_err(pg_err("record_on_call"))?
            .filter(|s| !s.trim().is_empty());
        let monitor_name_pattern: Option<String> = row
            .try_get::<Option<String>, _>("monitorNamePattern")
            .map_err(pg_err("record_on_call"))?
            .filter(|s| !s.trim().is_empty());
        let monitor_description_pattern: Option<String> = row
            .try_get::<Option<String>, _>("monitorDescriptionPattern")
            .map_err(pg_err("record_on_call"))?
            .filter(|s| !s.trim().is_empty());

        out.push(LoadedOnCallRule {
            id,
            name,
            page_as_observers,
            when_to_page,
            ai_hold_time_in_minutes,
            criteria,
            title_pattern,
            description_pattern,
            monitor_name_pattern,
            monitor_description_pattern,
            policy_ids: policies_by_rule.get(&id).cloned().unwrap_or_default(),
            severity_ids: severities_by_rule.get(&id).cloned().unwrap_or_default(),
            label_ids: labels_by_rule.get(&id).cloned().unwrap_or_default(),
            monitor_ids: monitors_by_rule.get(&id).cloned().unwrap_or_default(),
            monitor_label_ids: monitor_labels_by_rule.get(&id).cloned().unwrap_or_default(),
        });
    }
    Ok(out)
}

/// The policies each rule names. A rule saved before its policies were checked may name another
/// project's, whose responders are not to be paged about this one (`OnCallRulePolicyScope`).
async fn load_policies_by_rule(
    pool: &PgPool,
    join_table: &str,
    fk_col: &str,
    project_id: Uuid,
    rule_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Uuid>>, DomainError> {
    let sql = format!(
        r#"SELECT named."{fk_col}", named."onCallDutyPolicyId"
           FROM "{join_table}" named
           JOIN "OnCallDutyPolicy" policy ON policy."_id" = named."onCallDutyPolicyId"
           WHERE named."{fk_col}" = ANY($1)
             AND policy."projectId" = $2
             AND policy."deletedAt" IS NULL
           ORDER BY named."onCallDutyPolicyId" ASC"#
    );
    let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(rule_ids)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    let mut map: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (rid, tid) in pairs {
        let entry = map.entry(rid).or_default();
        if !entry.contains(&tid) {
            entry.push(tid);
        }
    }
    Ok(map)
}

async fn load_rule_uuid_join_set(
    pool: &PgPool,
    join_table: &str,
    fk_col: &str,
    target_col: &str,
    rule_ids: &[Uuid],
) -> Result<HashMap<Uuid, HashSet<Uuid>>, DomainError> {
    let sql = format!(
        r#"SELECT "{fk_col}", "{target_col}"
           FROM "{join_table}"
           WHERE "{fk_col}" = ANY($1)"#
    );
    let pairs: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(rule_ids)
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    let mut map: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (rid, tid) in pairs {
        map.entry(rid).or_default().insert(tid);
    }
    Ok(map)
}

impl LoadedOnCallRule {
    /// Whether a condition of it asks who owns the alert (`hasOwnerCondition`).
    pub(super) fn asks_who_owns_it(&self) -> bool {
        let filters = self.criteria.as_ref().and_then(|set| set.get("filters"));
        filters
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|filter| filter.get("field").and_then(Value::as_str) == Some(OWNERS_FIELD))
    }
}

pub(super) fn rule_matches_record(rule: &LoadedOnCallRule, snapshot: &RecordSnapshot) -> bool {
    if let Some(criteria) = rule.criteria.as_ref().filter(|v| !v.is_null()) {
        return conditions_hold(criteria, &snapshot.asked()) == Some(true);
    }
    rule_matches_legacy(rule, snapshot)
}

fn rule_matches_legacy(rule: &LoadedOnCallRule, snapshot: &RecordSnapshot) -> bool {
    if !rule.monitor_ids.is_empty()
        && !snapshot
            .monitors
            .iter()
            .any(|m| rule.monitor_ids.contains(&m.id))
    {
        return false;
    }

    if !rule.severity_ids.is_empty() {
        let Some(sev) = snapshot.severity_id else {
            return false;
        };
        if !rule.severity_ids.contains(&sev) {
            return false;
        }
    }

    if !rule.label_ids.is_empty()
        && !snapshot
            .label_ids
            .iter()
            .any(|l| rule.label_ids.contains(l))
    {
        return false;
    }

    let has_monitor_criteria = !rule.monitor_label_ids.is_empty()
        || rule.monitor_name_pattern.is_some()
        || rule.monitor_description_pattern.is_some();
    if has_monitor_criteria {
        if snapshot.monitors.is_empty() {
            return false;
        }
        let mut any_monitor_matched = false;
        for monitor in &snapshot.monitors {
            if !rule.monitor_label_ids.is_empty()
                && !monitor
                    .label_ids
                    .iter()
                    .any(|l| rule.monitor_label_ids.contains(l))
            {
                continue;
            }
            if columns_match([
                (&monitor.name, rule.monitor_name_pattern.as_deref()),
                (
                    &monitor.description,
                    rule.monitor_description_pattern.as_deref(),
                ),
            ]) != Some(true)
            {
                continue;
            }
            any_monitor_matched = true;
            break;
        }
        if !any_monitor_matched {
            return false;
        }
    }

    columns_match([
        (&snapshot.title, rule.title_pattern.as_deref()),
        (&snapshot.description, rule.description_pattern.as_deref()),
    ]) == Some(true)
}

/// Puts the policies on the record, and answers which of them were not on it already. One that
/// cannot be put on it is among them: it pages all the same.
pub(super) async fn attach_rule_responder_policies(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    record_id: Uuid,
    policy_ids: &[Uuid],
) -> Vec<Uuid> {
    let sql = format!(
        r#"INSERT INTO "{join}" ("{rec_col}", "onCallDutyPolicyId")
           VALUES ($1, $2)
           ON CONFLICT DO NOTHING"#,
        join = spec.join_table,
        rec_col = spec.join_record_col,
    );
    let mut attached = Vec::new();
    for &pid in policy_ids {
        match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(record_id)
            .bind(pid)
            .execute(pool)
            .await
        {
            Ok(written) if written.rows_affected() == 0 => continue,
            Ok(_) => {}
            Err(err) => tracing::warn!(
                table = spec.join_table,
                record_id = %record_id,
                policy_id = %pid,
                error = %err,
                "Failed attaching rule-matched on-call policy to record; continuing to schedule page"
            ),
        }
        attached.push(pid);
    }
    attached
}

pub(super) async fn load_policy_archive_flags(
    pool: &PgPool,
    project_id: Uuid,
    policy_ids: &[Uuid],
) -> Result<HashMap<Uuid, bool>, DomainError> {
    if policy_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "_id", COALESCE("isArchived", FALSE)
           FROM "OnCallDutyPolicy"
           WHERE "projectId" = $1
             AND "_id" = ANY($2)
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(policy_ids)
    .fetch_all(pool)
    .await
    .map_err(pg_err("record_on_call"))?;
    Ok(rows.into_iter().collect())
}

pub(super) async fn stamp_on_call_policies_started(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    record_id: Uuid,
    now: DateTime<Utc>,
) -> Result<bool, DomainError> {
    let extra_set = if spec.has_is_on_call_policy_executed {
        r#", "isOnCallPolicyExecuted" = TRUE"#
    } else {
        ""
    };
    let sql = format!(
        r#"UPDATE "{table}"
           SET "onCallPoliciesStartedAt" = $2{extra_set},
               "updatedAt" = now()
           WHERE "_id" = $1
             AND "onCallPoliciesStartedAt" IS NULL
             AND "deletedAt" IS NULL
           RETURNING "_id""#,
        table = spec.record_table,
    );
    let claimed: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .bind(now)
        .fetch_optional(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    if claimed.is_some() && spec.has_is_on_call_policy_executed {
        let written = ["isOnCallPolicyExecuted"];
        ou_db_pg::announce_update(spec.record_table, &[record_id], &written).await;
    }
    Ok(claimed.is_some())
}

/// The policies that ran about the record already: ever, or since `since`.
pub(super) async fn load_already_started_policy_ids(
    pool: &PgPool,
    spec: RecordOnCallSpec,
    record_id: Uuid,
    since: Option<DateTime<Utc>>,
) -> Result<HashSet<Uuid>, DomainError> {
    let sql = format!(
        r#"SELECT DISTINCT "onCallDutyPolicyId"
           FROM "OnCallDutyPolicyExecutionLog"
           WHERE "{col}" = $1
             AND "onCallDutyPolicyId" IS NOT NULL
             AND ($2::timestamptz IS NULL OR "createdAt" >= $2)
             AND "deletedAt" IS NULL"#,
        col = spec.triggered_by_col,
    );
    let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(record_id)
        .bind(since)
        .fetch_all(pool)
        .await
        .map_err(pg_err("record_on_call"))?;
    Ok(ids.into_iter().collect())
}
