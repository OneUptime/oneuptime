//! Permission backfills and pending team invitation acceptance migrations.

use super::*;

// ============================================================================
// 6. AddScheduledMaintenanceTemplateOwnerPermissions (#100)
// ============================================================================

const OLD_SM_OWNER_USER: &str = "CreateScheduledMaintenanceOwnerUser";
const OLD_SM_OWNER_TEAM: &str = "CreateScheduledMaintenanceOwnerTeam";
const NEW_SM_TEMPLATE_OWNER_USER: &str = "CreateScheduledMaintenanceTemplateOwnerUser";
const NEW_SM_TEMPLATE_OWNER_TEAM: &str = "CreateScheduledMaintenanceTemplateOwnerTeam";

pub(super) async fn add_scheduled_maintenance_template_owner_permissions(
    deps: &ExecutorDeps,
) -> Result<(), String> {
    let mut affected_team_projects: HashSet<(Uuid, Uuid)> = HashSet::new();
    let mut affected_api_key_projects: HashSet<Uuid> = HashSet::new();
    let mut copied_team: u64 = 0;
    let mut copied_api_key: u64 = 0;

    // --- TeamPermission ---
    let team_rows = sqlx::query(
        r#"SELECT tp."_id", tp."projectId", tp."teamId", tp."permission",
                  COALESCE(tp."isBlockPermission", false) AS "isBlockPermission",
                  COALESCE(tp."scope", 'All') AS "scope",
                  COALESCE(t."isPermissionsEditable", true) AS "isEditable"
           FROM "TeamPermission" tp
           LEFT JOIN "Team" t ON t."_id" = tp."teamId"
           WHERE tp."deletedAt" IS NULL
             AND tp."permission" IN ($1, $2)"#,
    )
    .bind(OLD_SM_OWNER_USER)
    .bind(OLD_SM_OWNER_TEAM)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut team_has_old_team: HashSet<(Uuid, bool)> = HashSet::new();
    let mut team_perm_ids: Vec<Uuid> = Vec::with_capacity(team_rows.len());
    for row in &team_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        team_perm_ids.push(id);
        let team_id: Option<Uuid> = row.try_get("teamId").ok().flatten();
        let perm: String = row.try_get("permission").unwrap_or_default();
        let is_block: bool = row.try_get("isBlockPermission").unwrap_or(false);
        if let Some(tid) = team_id {
            if perm == OLD_SM_OWNER_TEAM {
                team_has_old_team.insert((tid, is_block));
            }
        }
    }

    let mut team_labels: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !team_perm_ids.is_empty() {
        let label_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "teamPermissionId", "labelId"
               FROM "TeamPermissionLabel"
               WHERE "teamPermissionId" = ANY($1::uuid[])"#,
        )
        .bind(&team_perm_ids)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;
        for (pid, lid) in label_rows {
            team_labels.entry(pid).or_default().push(lid);
        }
    }

    for row in team_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let project_id: Option<Uuid> = row.try_get("projectId").ok().flatten();
        let team_id: Option<Uuid> = row.try_get("teamId").ok().flatten();
        let (Some(project_id), Some(team_id)) = (project_id, team_id) else {
            continue;
        };
        let perm: String = row.try_get("permission").unwrap_or_default();
        let is_block: bool = row.try_get("isBlockPermission").unwrap_or(false);
        let scope: String = row.try_get("scope").unwrap_or_else(|_| "All".to_string());
        let is_editable: bool = row.try_get("isEditable").unwrap_or(true);

        let new_perm = if perm == OLD_SM_OWNER_TEAM {
            NEW_SM_TEMPLATE_OWNER_TEAM
        } else {
            NEW_SM_TEMPLATE_OWNER_USER
        };

        // Allow-side gate: never widen access when team lacks OLD_SM_OWNER_TEAM.
        if new_perm == NEW_SM_TEMPLATE_OWNER_USER
            && !is_block
            && !team_has_old_team.contains(&(team_id, false))
        {
            continue;
        }
        if !is_editable {
            continue;
        }

        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "TeamPermission"
                   WHERE "teamId" = $1
                     AND "permission" = $2
                     AND COALESCE("isBlockPermission", false) = $3
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(team_id)
        .bind(new_perm)
        .bind(is_block)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(true);
        if exists {
            continue;
        }

        let new_id = Uuid::new_v4();
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "TeamPermission" (
                   "_id", "version", "projectId", "teamId", "permission",
                   "isBlockPermission", "scope", "createdByActorType"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(team_id)
        .bind(new_perm)
        .bind(is_block)
        .bind(&scope)
        .execute(&deps.pool)
        .await
        {
            tracing::error!(
                %team_id,
                new_perm,
                error = %err,
                "AddScheduledMaintenanceTemplateOwnerPermissions: failed inserting TeamPermission"
            );
            continue;
        }

        if let Some(labels) = team_labels.get(&id) {
            for &label_id in labels {
                let _ = sqlx::query(
                    r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(new_id)
                .bind(label_id)
                .execute(&deps.pool)
                .await;
            }
        }

        copied_team += 1;
        affected_team_projects.insert((team_id, project_id));
    }

    // --- ApiKeyPermission ---
    let key_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "apiKeyId", "permission",
                  COALESCE("isBlockPermission", false) AS "isBlockPermission"
           FROM "ApiKeyPermission"
           WHERE "deletedAt" IS NULL
             AND "permission" IN ($1, $2)"#,
    )
    .bind(OLD_SM_OWNER_USER)
    .bind(OLD_SM_OWNER_TEAM)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut key_has_old_team: HashSet<(Uuid, bool)> = HashSet::new();
    let mut key_perm_ids: Vec<Uuid> = Vec::with_capacity(key_rows.len());
    for row in &key_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        key_perm_ids.push(id);
        let key_id: Option<Uuid> = row.try_get("apiKeyId").ok().flatten();
        let perm: String = row.try_get("permission").unwrap_or_default();
        let is_block: bool = row.try_get("isBlockPermission").unwrap_or(false);
        if let Some(kid) = key_id {
            if perm == OLD_SM_OWNER_TEAM {
                key_has_old_team.insert((kid, is_block));
            }
        }
    }

    let mut key_labels: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !key_perm_ids.is_empty() {
        let label_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "apiKeyPermissionId", "labelId"
               FROM "ApiKeyPermissionLabel"
               WHERE "apiKeyPermissionId" = ANY($1::uuid[])"#,
        )
        .bind(&key_perm_ids)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;
        for (pid, lid) in label_rows {
            key_labels.entry(pid).or_default().push(lid);
        }
    }

    for row in key_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let project_id: Option<Uuid> = row.try_get("projectId").ok().flatten();
        let key_id: Option<Uuid> = row.try_get("apiKeyId").ok().flatten();
        let (Some(project_id), Some(key_id)) = (project_id, key_id) else {
            continue;
        };
        let perm: String = row.try_get("permission").unwrap_or_default();
        let is_block: bool = row.try_get("isBlockPermission").unwrap_or(false);
        let new_perm = if perm == OLD_SM_OWNER_TEAM {
            NEW_SM_TEMPLATE_OWNER_TEAM
        } else {
            NEW_SM_TEMPLATE_OWNER_USER
        };
        if new_perm == NEW_SM_TEMPLATE_OWNER_USER
            && !is_block
            && !key_has_old_team.contains(&(key_id, false))
        {
            continue;
        }
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "ApiKeyPermission"
                   WHERE "apiKeyId" = $1
                     AND "permission" = $2
                     AND COALESCE("isBlockPermission", false) = $3
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(key_id)
        .bind(new_perm)
        .bind(is_block)
        .fetch_one(&deps.pool)
        .await
        .unwrap_or(true);
        if exists {
            continue;
        }

        let new_id = Uuid::new_v4();
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "ApiKeyPermission" (
                   "_id", "version", "projectId", "apiKeyId", "permission",
                   "isBlockPermission", "createdByActorType"
               ) VALUES ($1, 1, $2, $3, $4, $5, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(key_id)
        .bind(new_perm)
        .bind(is_block)
        .execute(&deps.pool)
        .await
        {
            tracing::error!(
                %key_id,
                new_perm,
                error = %err,
                "AddScheduledMaintenanceTemplateOwnerPermissions: failed inserting ApiKeyPermission"
            );
            continue;
        }

        if let Some(labels) = key_labels.get(&id) {
            for &label_id in labels {
                let _ = sqlx::query(
                    r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(new_id)
                .bind(label_id)
                .execute(&deps.pool)
                .await;
            }
        }

        copied_api_key += 1;
        affected_api_key_projects.insert(project_id);
    }

    drop_team_members_permission_cache(deps, &affected_team_projects).await;
    bump_api_key_permission_generations(deps, &affected_api_key_projects).await;

    tracing::info!(
        "AddScheduledMaintenanceTemplateOwnerPermissions: copied {copied_team} team and {copied_api_key} API key permission(s)."
    );
    Ok(())
}

// ============================================================================
// 7. AcceptPendingTeamInvitationsOfProjectMembers (#119)
// ============================================================================

pub(super) async fn accept_pending_team_invitations_of_project_members(
    deps: &ExecutorDeps,
) -> Result<(), String> {
    accept_pending_team_invitations_of_project_members_with_page_size(deps, PAGE_SIZE).await
}

pub(super) async fn accept_pending_team_invitations_of_project_members_with_page_size(
    deps: &ExecutorDeps,
    page_size: i64,
) -> Result<(), String> {
    let mut cursor: Option<(Uuid, Uuid)> = None;
    let mut accepted_rows: u64 = 0;

    loop {
        let pairs: Vec<(Uuid, Uuid)> = match cursor {
            Some((last_user, last_project)) => sqlx::query_as(
                r#"SELECT DISTINCT pending."userId", pending."projectId"
                   FROM "TeamMember" pending
                   WHERE pending."hasAcceptedInvitation" = false
                     AND pending."deletedAt" IS NULL
                     AND pending."userId" IS NOT NULL
                     AND pending."projectId" IS NOT NULL
                     AND EXISTS (
                         SELECT 1 FROM "TeamMember" accepted
                         WHERE accepted."userId" = pending."userId"
                           AND accepted."projectId" = pending."projectId"
                           AND accepted."hasAcceptedInvitation" = true
                           AND accepted."deletedAt" IS NULL
                     )
                     AND (pending."userId", pending."projectId") > ($1, $2)
                   ORDER BY pending."userId" ASC, pending."projectId" ASC
                   LIMIT $3"#,
            )
            .bind(last_user)
            .bind(last_project)
            .bind(page_size)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
            None => sqlx::query_as(
                r#"SELECT DISTINCT pending."userId", pending."projectId"
                   FROM "TeamMember" pending
                   WHERE pending."hasAcceptedInvitation" = false
                     AND pending."deletedAt" IS NULL
                     AND pending."userId" IS NOT NULL
                     AND pending."projectId" IS NOT NULL
                     AND EXISTS (
                         SELECT 1 FROM "TeamMember" accepted
                         WHERE accepted."userId" = pending."userId"
                           AND accepted."projectId" = pending."projectId"
                           AND accepted."hasAcceptedInvitation" = true
                           AND accepted."deletedAt" IS NULL
                     )
                   ORDER BY pending."userId" ASC, pending."projectId" ASC
                   LIMIT $1"#,
            )
            .bind(page_size)
            .fetch_all(&deps.pool)
            .await
            .map_err(|err| err.to_string())?,
        };

        let len = pairs.len();
        let last = pairs.last().copied();
        for (user_id, project_id) in pairs {
            match sqlx::query(
                r#"UPDATE "TeamMember"
                   SET "hasAcceptedInvitation" = true,
                       "invitationAcceptedAt" = now(),
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "userId" = $1
                     AND "projectId" = $2
                     AND "hasAcceptedInvitation" = false
                     AND "deletedAt" IS NULL"#,
            )
            .bind(user_id)
            .bind(project_id)
            .execute(&deps.pool)
            .await
            {
                Ok(done) if done.rows_affected() > 0 => {
                    accepted_rows += done.rows_affected();
                    drop_user_project_permission_cache(deps, user_id, project_id).await;
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::error!(
                        %user_id,
                        %project_id,
                        error = %err,
                        "AcceptPendingTeamInvitationsOfProjectMembers: failed accepting invitations"
                    );
                }
            }
        }
        if (len as i64) < page_size {
            break;
        }
        cursor = last;
    }

    tracing::info!(
        "AcceptPendingTeamInvitationsOfProjectMembers: accepted {accepted_rows} pending invitation(s)."
    );
    Ok(())
}

// ============================================================================
// 8. AddTelemetryServiceMetricsPermissions (#127)
// ============================================================================

pub(super) const READ_TRACES_PERM: &str = "ReadTelemetryServiceTraces";
pub(super) const READ_METRICS_PERM: &str = "ReadTelemetryServiceMetrics";
const TELEMETRY_METRICS_INPUT_PERMS: &[&str] = &[
    "ReadTelemetryServiceTraces",
    "ReadTelemetryServiceMetrics",
    "CreateTelemetryServiceTraces",
    "CreateTelemetryServiceMetrics",
    "DeleteTelemetryServiceTraces",
    "DeleteTelemetryServiceMetrics",
];

#[derive(Debug, Clone)]
pub(crate) struct MetricPermissionGrant {
    pub row_id: Option<Uuid>,
    pub grantee_id: Uuid,
    pub project_id: Uuid,
    pub permission: String,
    pub is_block: bool,
    pub scope: Option<String>,
    pub label_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlannedMetricCopy {
    pub grantee_id: Uuid,
    pub project_id: Uuid,
    pub scope: Option<String>,
    pub label_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlannedMetricUpdate {
    pub row_id: Uuid,
    pub grantee_id: Uuid,
    pub project_id: Uuid,
    pub scope: Option<String>,
    pub label_ids: Vec<Uuid>,
}

#[derive(Debug, Default)]
pub(crate) struct MetricPermissionPlan {
    pub copies: Vec<PlannedMetricCopy>,
    pub updates: Vec<PlannedMetricUpdate>,
    pub conflicts: usize,
}

fn metric_reach(scope: Option<&str>, label_ids: &[Uuid]) -> String {
    if scope == Some("Owned") {
        return "owned".to_string();
    }
    if label_ids.is_empty() {
        return "all".to_string();
    }
    let mut sorted: Vec<String> = label_ids.iter().map(Uuid::to_string).collect();
    sorted.sort();
    sorted.dedup();
    format!("labels:{}", sorted.join(","))
}

pub(crate) fn plan_metric_permission_copies(
    grants: &[MetricPermissionGrant],
) -> MetricPermissionPlan {
    let mut allows: HashMap<(Uuid, String), MetricPermissionGrant> = HashMap::new();
    let mut labelled_metric_blocks: HashSet<Uuid> = HashSet::new();

    for grant in grants {
        if grant.is_block {
            if grant.permission == READ_METRICS_PERM && !grant.label_ids.is_empty() {
                labelled_metric_blocks.insert(grant.grantee_id);
            }
        } else {
            allows
                .entry((grant.grantee_id, grant.permission.clone()))
                .or_insert_with(|| grant.clone());
        }
    }

    let mut plan = MetricPermissionPlan::default();
    for grant in grants {
        if grant.is_block || grant.permission != READ_TRACES_PERM {
            continue;
        }
        let target_labels = if grant.scope.as_deref() == Some("Owned") {
            Vec::new()
        } else {
            grant.label_ids.clone()
        };
        let target_reach = metric_reach(grant.scope.as_deref(), &target_labels);

        if let Some(existing) = allows.get(&(grant.grantee_id, READ_METRICS_PERM.to_string())) {
            let existing_reach = metric_reach(existing.scope.as_deref(), &existing.label_ids);
            if existing_reach == target_reach {
                continue;
            }
            let Some(existing_row_id) = existing.row_id else {
                continue;
            };
            if !target_labels.is_empty() && labelled_metric_blocks.contains(&grant.grantee_id) {
                plan.conflicts += 1;
                continue;
            }
            plan.updates.push(PlannedMetricUpdate {
                row_id: existing_row_id,
                grantee_id: grant.grantee_id,
                project_id: grant.project_id,
                scope: grant.scope.clone(),
                label_ids: target_labels,
            });
        } else {
            if !target_labels.is_empty() && labelled_metric_blocks.contains(&grant.grantee_id) {
                plan.conflicts += 1;
                continue;
            }
            plan.copies.push(PlannedMetricCopy {
                grantee_id: grant.grantee_id,
                project_id: grant.project_id,
                scope: grant.scope.clone(),
                label_ids: target_labels.clone(),
            });
            allows.insert(
                (grant.grantee_id, READ_METRICS_PERM.to_string()),
                MetricPermissionGrant {
                    row_id: None,
                    grantee_id: grant.grantee_id,
                    project_id: grant.project_id,
                    permission: READ_METRICS_PERM.to_string(),
                    is_block: false,
                    scope: grant.scope.clone(),
                    label_ids: target_labels,
                },
            );
        }
    }

    plan
}

pub(super) async fn add_telemetry_service_metrics_permissions(
    deps: &ExecutorDeps,
) -> Result<(), String> {
    let mut affected_team_projects: HashSet<(Uuid, Uuid)> = HashSet::new();
    let mut affected_api_key_projects: HashSet<Uuid> = HashSet::new();

    // --- Teams ---
    let team_rows = sqlx::query(
        r#"SELECT tp."_id", tp."projectId", tp."teamId", tp."permission",
                  COALESCE(tp."isBlockPermission", false) AS "isBlockPermission",
                  tp."scope",
                  COALESCE(t."isPermissionsEditable", true) AS "isEditable"
           FROM "TeamPermission" tp
           LEFT JOIN "Team" t ON t."_id" = tp."teamId"
           WHERE tp."deletedAt" IS NULL
             AND tp."permission" = ANY($1::text[])
           ORDER BY tp."_id" ASC"#,
    )
    .bind(TELEMETRY_METRICS_INPUT_PERMS)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let mut team_perm_ids: Vec<Uuid> = Vec::with_capacity(team_rows.len());
    let mut team_editable: HashMap<Uuid, bool> = HashMap::new();
    for row in &team_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        team_perm_ids.push(id);
        if let Ok(Some(tid)) = row.try_get::<Option<Uuid>, _>("teamId") {
            let editable: bool = row.try_get("isEditable").unwrap_or(true);
            team_editable.insert(tid, editable);
        }
    }

    let mut team_labels: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !team_perm_ids.is_empty() {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "teamPermissionId", "labelId"
               FROM "TeamPermissionLabel"
               WHERE "teamPermissionId" = ANY($1::uuid[])"#,
        )
        .bind(&team_perm_ids)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;
        for (pid, lid) in rows {
            team_labels.entry(pid).or_default().push(lid);
        }
    }

    let mut team_grants = Vec::with_capacity(team_rows.len());
    for row in team_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let (Ok(Some(project_id)), Ok(Some(team_id))) = (
            row.try_get::<Option<Uuid>, _>("projectId"),
            row.try_get::<Option<Uuid>, _>("teamId"),
        ) else {
            continue;
        };
        team_grants.push(MetricPermissionGrant {
            row_id: Some(id),
            grantee_id: team_id,
            project_id,
            permission: row.try_get("permission").unwrap_or_default(),
            is_block: row.try_get("isBlockPermission").unwrap_or(false),
            scope: row.try_get("scope").ok().flatten(),
            label_ids: team_labels.remove(&id).unwrap_or_default(),
        });
    }

    let team_plan = plan_metric_permission_copies(&team_grants);
    for copy in &team_plan.copies {
        if !team_editable.get(&copy.grantee_id).copied().unwrap_or(true) {
            continue;
        }
        let new_id = Uuid::new_v4();
        let scope = copy.scope.as_deref().unwrap_or("All");
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "TeamPermission" (
                   "_id", "version", "projectId", "teamId", "permission",
                   "isBlockPermission", "scope", "createdByActorType"
               ) VALUES ($1, 1, $2, $3, $4, false, $5, 'System')"#,
        )
        .bind(new_id)
        .bind(copy.project_id)
        .bind(copy.grantee_id)
        .bind(READ_METRICS_PERM)
        .bind(scope)
        .execute(&deps.pool)
        .await
        {
            tracing::error!(team_id = %copy.grantee_id, error = %err, "AddTelemetryServiceMetricsPermissions: copy failed");
            continue;
        }
        for &lid in &copy.label_ids {
            let _ = sqlx::query(
                r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
                   VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
            )
            .bind(new_id)
            .bind(lid)
            .execute(&deps.pool)
            .await;
        }
        affected_team_projects.insert((copy.grantee_id, copy.project_id));
    }

    for upd in &team_plan.updates {
        if !team_editable.get(&upd.grantee_id).copied().unwrap_or(true) {
            continue;
        }
        let scope = upd.scope.as_deref().unwrap_or("All");
        let res: Result<(), sqlx::Error> = async {
            let mut tx = deps.pool.begin().await?;
            sqlx::query(
                r#"UPDATE "TeamPermission"
                   SET "scope" = $2, "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(upd.row_id)
            .bind(scope)
            .execute(&mut *tx)
            .await?;
            sqlx::query(r#"DELETE FROM "TeamPermissionLabel" WHERE "teamPermissionId" = $1"#)
                .bind(upd.row_id)
                .execute(&mut *tx)
                .await?;
            for &lid in &upd.label_ids {
                sqlx::query(
                    r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(upd.row_id)
                .bind(lid)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await
        }
        .await;
        if let Err(err) = res {
            tracing::error!(row_id = %upd.row_id, error = %err, "AddTelemetryServiceMetricsPermissions: update failed");
        } else {
            affected_team_projects.insert((upd.grantee_id, upd.project_id));
        }
    }

    // --- API Keys ---
    let key_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "apiKeyId", "permission",
                  COALESCE("isBlockPermission", false) AS "isBlockPermission"
           FROM "ApiKeyPermission"
           WHERE "deletedAt" IS NULL
             AND "permission" = ANY($1::text[])
           ORDER BY "_id" ASC"#,
    )
    .bind(TELEMETRY_METRICS_INPUT_PERMS)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| err.to_string())?;

    let key_perm_ids: Vec<Uuid> = key_rows
        .iter()
        .filter_map(|r| r.try_get::<Uuid, _>("_id").ok())
        .collect();
    let mut key_labels: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    if !key_perm_ids.is_empty() {
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            r#"SELECT "apiKeyPermissionId", "labelId"
               FROM "ApiKeyPermissionLabel"
               WHERE "apiKeyPermissionId" = ANY($1::uuid[])"#,
        )
        .bind(&key_perm_ids)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| err.to_string())?;
        for (pid, lid) in rows {
            key_labels.entry(pid).or_default().push(lid);
        }
    }

    let mut key_grants = Vec::with_capacity(key_rows.len());
    for row in key_rows {
        let id: Uuid = row.try_get("_id").map_err(|err| err.to_string())?;
        let (Ok(Some(project_id)), Ok(Some(api_key_id))) = (
            row.try_get::<Option<Uuid>, _>("projectId"),
            row.try_get::<Option<Uuid>, _>("apiKeyId"),
        ) else {
            continue;
        };
        key_grants.push(MetricPermissionGrant {
            row_id: Some(id),
            grantee_id: api_key_id,
            project_id,
            permission: row.try_get("permission").unwrap_or_default(),
            is_block: row.try_get("isBlockPermission").unwrap_or(false),
            scope: None,
            label_ids: key_labels.remove(&id).unwrap_or_default(),
        });
    }

    let key_plan = plan_metric_permission_copies(&key_grants);
    for copy in &key_plan.copies {
        let new_id = Uuid::new_v4();
        if let Err(err) = sqlx::query(
            r#"INSERT INTO "ApiKeyPermission" (
                   "_id", "version", "projectId", "apiKeyId", "permission",
                   "isBlockPermission", "createdByActorType"
               ) VALUES ($1, 1, $2, $3, $4, false, 'System')"#,
        )
        .bind(new_id)
        .bind(copy.project_id)
        .bind(copy.grantee_id)
        .bind(READ_METRICS_PERM)
        .execute(&deps.pool)
        .await
        {
            tracing::error!(api_key_id = %copy.grantee_id, error = %err, "AddTelemetryServiceMetricsPermissions: API key copy failed");
            continue;
        }
        for &lid in &copy.label_ids {
            let _ = sqlx::query(
                r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
                   VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
            )
            .bind(new_id)
            .bind(lid)
            .execute(&deps.pool)
            .await;
        }
        affected_api_key_projects.insert(copy.project_id);
    }

    for upd in &key_plan.updates {
        let res: Result<(), sqlx::Error> = async {
            let mut tx = deps.pool.begin().await?;
            sqlx::query(r#"DELETE FROM "ApiKeyPermissionLabel" WHERE "apiKeyPermissionId" = $1"#)
                .bind(upd.row_id)
                .execute(&mut *tx)
                .await?;
            for &lid in &upd.label_ids {
                sqlx::query(
                    r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
                       VALUES ($1, $2) ON CONFLICT DO NOTHING"#,
                )
                .bind(upd.row_id)
                .bind(lid)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await
        }
        .await;
        if let Err(err) = res {
            tracing::error!(row_id = %upd.row_id, error = %err, "AddTelemetryServiceMetricsPermissions: API key update failed");
        } else {
            affected_api_key_projects.insert(upd.project_id);
        }
    }

    drop_team_members_permission_cache(deps, &affected_team_projects).await;
    bump_api_key_permission_generations(deps, &affected_api_key_projects).await;

    tracing::info!(
        team_copies = team_plan.copies.len(),
        team_updates = team_plan.updates.len(),
        team_conflicts = team_plan.conflicts,
        key_copies = key_plan.copies.len(),
        key_updates = key_plan.updates.len(),
        key_conflicts = key_plan.conflicts,
        "AddTelemetryServiceMetricsPermissions completed."
    );
    Ok(())
}
