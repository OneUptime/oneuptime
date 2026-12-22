//! Live caller permission reconstruction and periodic refresh for
//! `MonitorTemplate:RunTemplateChanges` (`#16543`, matching Node
//! `MonitorTemplateChangeRunner.ts`).

use crate::cron::HandlerError;
use crate::executors::support::{failed, ExecutorDeps};
use ou_db_pg::metadata::find_table;
use ou_db_pg::rbac::RbacEngine;
use ou_db_pg::{
    DatabaseRequestType, DbError, InteractionProps, PermissionScope, PlanType,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Refresh cadence for the requesting user's live project membership and permissions
/// (`MONITOR_TEMPLATE_CHANGE_PERMISSION_REFRESH_MS = 30 * 1000`).
pub(super) const PERMISSION_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

pub(super) const ACTOR_GONE_MESSAGE: &str = "The person who asked for this change is no longer in OneUptime, so it was stopped. What it changed is kept.";
pub(super) const ACTOR_NOT_MEMBER_MESSAGE: &str = "The person who asked for this change is no longer a member of the project, so it was stopped. What it changed is kept.";
pub(super) const ACTOR_CANNOT_EDIT_MONITORS_MESSAGE: &str = "You may not edit monitors in this project, so you cannot change their template. Ask a Project Owner or Project Admin.";
pub(super) const MONITOR_UNREACHABLE_MESSAGE: &str =
    "This monitor does not exist in this project, or you do not have access to it.";

const PROJECT_UNREACHABLE_MESSAGE: &str =
    "This project is no longer available, so the change was stopped. What it changed is kept.";

type TeamPermissionRow = (
    String,
    Option<bool>,
    Option<String>,
    Option<String>,
    Option<String>,
    Vec<String>,
);

/// Live execution identity for a `MonitorTemplateChange` run.
pub(super) struct TemplateChangeActor {
    user_id: Option<Uuid>,
    alert_policy_id: Option<Uuid>,
    project_id: Uuid,
    props: InteractionProps,
    refreshed_at: Instant,
}

impl TemplateChangeActor {
    /// Builds the execution identity for `MonitorTemplateChange`.
    ///
    /// - Network alert policy changes act as OneUptime (`is_root: true`), matching
    ///   Node `MonitorTemplateChangeRunner.ts:2192`.
    /// - All other changes require a live `createdByUserId` who is still an active
    ///   member (or master admin) holding `Monitor` update permission.
    pub(super) async fn load(
        deps: &ExecutorDeps,
        project_id: Uuid,
        created_by_user_id: Option<Uuid>,
        alert_policy_id: Option<Uuid>,
    ) -> Result<Self, String> {
        if alert_policy_id.is_some() {
            let mut props = InteractionProps::root();
            props.tenant_id = Some(project_id.to_string());
            return Ok(Self {
                user_id: created_by_user_id,
                alert_policy_id,
                project_id,
                props,
                refreshed_at: Instant::now(),
            });
        }
        let Some(uid) = created_by_user_id else {
            return Err(ACTOR_GONE_MESSAGE.to_string());
        };
        let props = load_and_verify_user_props(deps, uid, project_id).await?;
        Ok(Self {
            user_id: Some(uid),
            alert_policy_id: None,
            project_id,
            props,
            refreshed_at: Instant::now(),
        })
    }

    pub(super) fn props(&self) -> &InteractionProps {
        &self.props
    }

    /// Periodically refreshes live membership and permissions so revocation mid-run
    /// halts the rollout within `PERMISSION_REFRESH_INTERVAL` (30s).
    pub(super) async fn refresh_if_due(&mut self, deps: &ExecutorDeps) -> Result<(), String> {
        if self.alert_policy_id.is_some()
            || self.refreshed_at.elapsed() < PERMISSION_REFRESH_INTERVAL
        {
            return Ok(());
        }
        let Some(uid) = self.user_id else {
            return Err(ACTOR_GONE_MESSAGE.to_string());
        };
        self.props = load_and_verify_user_props(deps, uid, self.project_id).await?;
        self.refreshed_at = Instant::now();
        Ok(())
    }
}

fn parse_permission_scope(raw: Option<&str>) -> Option<PermissionScope> {
    match raw.map(str::trim) {
        Some("All") => Some(PermissionScope::All),
        Some("Owned") => Some(PermissionScope::Owned),
        Some("Labels") => Some(PermissionScope::Labels),
        _ => None,
    }
}

fn resolve_plan_type(deps: &ExecutorDeps, plan_id: Option<&str>) -> Option<PlanType> {
    let target = plan_id.map(str::trim).filter(|s| !s.is_empty())?;
    for key in [
        "SUBSCRIPTION_PLAN_BASIC",
        "SUBSCRIPTION_PLAN_GROWTH",
        "SUBSCRIPTION_PLAN_SCALE",
        "SUBSCRIPTION_PLAN_ENTERPRISE",
    ] {
        if let Some(raw) = deps.env.get(key) {
            let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
            if parts.len() >= 3 && (parts[1] == target || parts[2] == target) {
                return PlanType::parse(parts[0]);
            }
        }
    }
    None
}

fn is_subscription_status_unpaid(status: Option<&str>) -> bool {
    matches!(
        status
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("incomplete" | "incomplete_expired" | "past_due" | "canceled" | "unpaid" | "paused")
    )
}

async fn load_and_verify_user_props(
    deps: &ExecutorDeps,
    user_id: Uuid,
    project_id: Uuid,
) -> Result<InteractionProps, String> {
    let user_row = sqlx::query(
        r#"SELECT "isMasterAdmin" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Could not read user account: {err}"))?;
    let Some(user_row) = user_row else {
        return Err(ACTOR_GONE_MESSAGE.to_string());
    };
    let is_master_admin: bool = user_row
        .try_get::<Option<bool>, _>("isMasterAdmin")
        .ok()
        .flatten()
        .unwrap_or(false);

    let proj_row = sqlx::query(
        r#"SELECT "isBlocked", "paymentProviderPlanId", "paymentProviderSubscriptionStatus"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|err| format!("Could not read project state: {err}"))?;
    let Some(proj_row) = proj_row else {
        return Err(PROJECT_UNREACHABLE_MESSAGE.to_string());
    };
    let is_blocked: bool = proj_row
        .try_get::<Option<bool>, _>("isBlocked")
        .ok()
        .flatten()
        .unwrap_or(false);
    if is_blocked && !is_master_admin {
        return Err(PROJECT_UNREACHABLE_MESSAGE.to_string());
    }

    let team_uuids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "teamId"
           FROM "TeamMember"
           WHERE "userId" = $1
             AND "projectId" = $2
             AND "hasAcceptedInvitation" = true
             AND "teamId" IS NOT NULL
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC"#,
    )
    .bind(user_id)
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Could not read project memberships: {err}"))?;

    if !is_master_admin && team_uuids.is_empty() {
        return Err(ACTOR_NOT_MEMBER_MESSAGE.to_string());
    }

    let mut permissions: Vec<UserPermission> = Vec::new();
    if !team_uuids.is_empty() {
        permissions.push(UserPermission::allow("CurrentUser"));
        permissions.push(UserPermission::allow("UnAuthorizedSsoUser"));
        let rows: Vec<TeamPermissionRow> = sqlx::query_as(
            r#"SELECT tp."permission",
                      tp."isBlockPermission",
                      tp."scope",
                      tp."teamId"::text AS "teamId",
                      t."name" AS "teamName",
                      ARRAY(
                          SELECT tpl."labelId"::text
                          FROM "TeamPermissionLabel" tpl
                          JOIN "Label" l ON l."_id" = tpl."labelId" AND l."deletedAt" IS NULL
                          WHERE tpl."teamPermissionId" = tp."_id"
                          ORDER BY tpl."labelId"
                      ) AS "labelIds"
               FROM "TeamPermission" tp
               LEFT JOIN "Team" t ON t."_id" = tp."teamId" AND t."deletedAt" IS NULL
               WHERE tp."teamId" = ANY($1::uuid[])
                 AND tp."projectId" = $2
                 AND tp."deletedAt" IS NULL
               ORDER BY tp."createdAt" DESC, tp."_id" ASC"#,
        )
        .bind(&team_uuids)
        .bind(project_id)
        .fetch_all(&deps.pool)
        .await
        .map_err(|err| format!("Could not read team permissions: {err}"))?;

        for (perm_name, is_block, scope, team_id, team_name, label_ids) in rows {
            let mut row = if is_block.unwrap_or(false) {
                UserPermission::block(perm_name)
            } else {
                UserPermission::allow(perm_name)
            };
            row.scope = parse_permission_scope(scope.as_deref());
            row.team_id = team_id;
            row.team_name = team_name;
            row.label_ids = label_ids;
            permissions.push(row);
        }
        if !permissions.iter().any(|p| p.permission == "ProjectUser") {
            permissions.push(UserPermission::allow("ProjectUser"));
        }
    }

    let project_str = project_id.to_string();
    let mut props = InteractionProps::for_user(user_id.to_string(), Some(project_str.clone()));
    props.is_master_admin = is_master_admin;
    props.user_team_ids = team_uuids.iter().map(Uuid::to_string).collect();
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project_str.clone()],
        global_permissions: vec!["User".to_string(), "CurrentUser".to_string()],
    });
    if !permissions.is_empty() {
        props.user_tenant_access_permission.insert(
            project_str.clone(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions,
            },
        );
    }

    if deps.billing_enabled {
        let plan_id: Option<String> = proj_row
            .try_get::<Option<String>, _>("paymentProviderPlanId")
            .ok()
            .flatten();
        let sub_status: Option<String> = proj_row
            .try_get::<Option<String>, _>("paymentProviderSubscriptionStatus")
            .ok()
            .flatten();
        props.current_plan = resolve_plan_type(deps, plan_id.as_deref());
        props.is_subscription_unpaid = is_subscription_status_unpaid(sub_status.as_deref());
    }

    if !props.is_master_admin {
        let Some(monitor_table) = find_table("Monitor") else {
            return Err("Monitor table missing from schema.".to_string());
        };
        let held = RbacEngine::held_permissions_for(&props, Some(&project_str));
        if let Err(err) = deps.service.rbac().check_table_permission(
            monitor_table,
            &props,
            DatabaseRequestType::Update,
            &held,
        ) {
            if is_db_refusal(&err) {
                return Err(ACTOR_CANNOT_EDIT_MONITORS_MESSAGE.to_string());
            }
            return Err(err.to_string());
        }
    }

    Ok(props)
}

pub(super) async fn actor_can_read_template(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    template_id: Uuid,
) -> Result<bool, HandlerError> {
    if actor.props().is_root || actor.props().is_master_admin {
        return Ok(true);
    }
    let Some(tpl_table) = find_table("MonitorTemplate") else {
        return Ok(false);
    };
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(actor.project_id.to_string()),
    );
    query.insert("_id".to_string(), Value::String(template_id.to_string()));
    let id_select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    match deps
        .service
        .find_by(
            tpl_table,
            query,
            Some(&id_select),
            None,
            0,
            1,
            actor.props(),
            false,
        )
        .await
    {
        Ok(found) => Ok(!found.rows.is_empty()),
        Err(err) if is_db_refusal(&err) => Ok(false),
        Err(err) => Err(failed(err)),
    }
}

/// Reads a monitor's display name ONLY if `actor` has read access to that monitor
/// (`MonitorTemplateChangeRunner.readMonitorNameAsPerson`), preventing name leakage
/// on skipped/refused lines.
pub(super) async fn read_monitor_name_as_actor(
    deps: &ExecutorDeps,
    actor: &TemplateChangeActor,
    monitor_id: Uuid,
) -> Option<String> {
    if actor.props().is_root || actor.props().is_master_admin {
        return read_monitor_name_root(&deps.pool, actor.project_id, monitor_id).await;
    }
    let mon_table = find_table("Monitor")?;
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(actor.project_id.to_string()),
    );
    query.insert("_id".to_string(), Value::String(monitor_id.to_string()));
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("name".to_string(), Value::Bool(true)),
    ]);
    let found = deps
        .service
        .find_by(
            mon_table,
            query,
            Some(&select),
            None,
            0,
            1,
            actor.props(),
            false,
        )
        .await
        .ok()?;
    let row = found.rows.into_iter().next()?;
    let name = match row.get("name") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Object(obj)) => obj
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        _ => String::new(),
    };
    (!name.is_empty()).then_some(name)
}

async fn read_monitor_name_root(
    pool: &PgPool,
    project_id: Uuid,
    monitor_id: Uuid,
) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "name" FROM "Monitor" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
}

pub(super) fn is_db_refusal(err: &DbError) -> bool {
    matches!(
        err,
        DbError::BadData(_)
            | DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::PaymentRequired(_)
    )
}
