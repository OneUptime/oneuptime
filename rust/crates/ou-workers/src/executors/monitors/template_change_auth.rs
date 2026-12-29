//! Live caller permission reconstruction and periodic refresh for
//! `MonitorTemplate:RunTemplateChanges` (`#16543`, matching Node
//! `MonitorTemplateChangeRunner.ts`).

use crate::cron::HandlerError;
use crate::executors::support::{failed, ExecutorDeps};
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_billing::SubscriptionPlans;
use ou_db_pg::metadata::find_table;
use ou_db_pg::rbac::RbacEngine;
use ou_db_pg::{DatabaseRequestType, DbError, InteractionProps, PlanType};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Refresh cadence for the requesting user's live project membership and permissions
/// (`MONITOR_TEMPLATE_CHANGE_PERMISSION_REFRESH_MS = 30 * 1000`).
pub(super) const PERMISSION_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

pub(super) const ACTOR_GONE_MESSAGE: &str = "The person who asked for this change is no longer in OneUptime, so it was stopped. What it changed is kept.";
pub(super) const ACTOR_BLOCKED_MESSAGE: &str = "The person who asked for this change is blocked in OneUptime, so it was stopped. What it changed is kept.";
pub(super) const ACTOR_NOT_MEMBER_MESSAGE: &str = "The person who asked for this change is no longer a member of the project, so it was stopped. What it changed is kept.";
pub(super) const ACTOR_CANNOT_EDIT_MONITORS_MESSAGE: &str = "You may not edit monitors in this project, so you cannot change their template. Ask a Project Owner or Project Admin.";
pub(super) const MONITOR_UNREACHABLE_MESSAGE: &str =
    "This monitor does not exist in this project, or you do not have access to it.";

pub(super) const PROJECT_UNREACHABLE_MESSAGE: &str =
    "This project is no longer available, so the change was stopped. What it changed is kept.";

/// Why a monitor was not changed when the reason is the database's, whose words are for the log.
const MONITOR_NOT_CHANGED_MESSAGE: &str = "The monitor could not be changed. Try again, or ask a Project Admin to check the server's logs.";

/// Why a change does not go on as the person who asked for it.
#[derive(Debug, thiserror::Error)]
pub(super) enum CannotAct {
    /// They may not, or not any more: in words for them.
    #[error("{0}")]
    Refused(&'static str),
    /// What they may do could not be read, so the change goes on later.
    #[error(transparent)]
    NotRead(#[from] HandlerError),
}

/// Whether the project of a change is blocked, its plan, and what became of the plan's
/// subscription and of the one for what is metered.
type ProjectNow = (Option<bool>, Option<String>, Option<String>, Option<String>);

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
    ) -> Result<Self, CannotAct> {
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
            return Err(CannotAct::Refused(ACTOR_GONE_MESSAGE));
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
    pub(super) async fn refresh_if_due(&mut self, deps: &ExecutorDeps) -> Result<(), CannotAct> {
        if self.alert_policy_id.is_some()
            || self.refreshed_at.elapsed() < PERMISSION_REFRESH_INTERVAL
        {
            return Ok(());
        }
        let Some(uid) = self.user_id else {
            return Err(CannotAct::Refused(ACTOR_GONE_MESSAGE));
        };
        self.props = load_and_verify_user_props(deps, uid, self.project_id).await?;
        self.refreshed_at = Instant::now();
        Ok(())
    }
}

/// What the person who asked for a change may do in its project now. The change goes on while they
/// are in OneUptime and on a team of the project, neither of the two is blocked, and they may edit
/// monitors there. An admin of the server is asked for the first alone, and not to be blocked.
async fn load_and_verify_user_props(
    deps: &ExecutorDeps,
    user_id: Uuid,
    project_id: Uuid,
) -> Result<InteractionProps, CannotAct> {
    let person: Option<(Option<bool>, Option<bool>)> = sqlx::query_as(
        r#"SELECT "isMasterAdmin", "isBlocked" FROM "User"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;
    let is_master_admin = match person {
        None => return Err(CannotAct::Refused(ACTOR_GONE_MESSAGE)),
        // Their memberships stay when they are blocked: only this says that they may do nothing.
        Some((_, Some(true))) => return Err(CannotAct::Refused(ACTOR_BLOCKED_MESSAGE)),
        Some((is_master_admin, _)) => is_master_admin == Some(true),
    };

    let project: Option<ProjectNow> = sqlx::query_as(
        r#"SELECT "isBlocked", "paymentProviderPlanId", "paymentProviderSubscriptionStatus",
                  "paymentProviderMeteredSubscriptionStatus"
           FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;
    let Some((_, plan_id, plan_status, metered_status)) = project
        .filter(|(is_project_blocked, ..)| is_master_admin || *is_project_blocked != Some(true))
    else {
        return Err(CannotAct::Refused(PROJECT_UNREACHABLE_MESSAGE));
    };

    let project = project_id.to_string();
    let mut props = props_of_person_in_project(&deps.pool, &user_id.to_string(), &project)
        .await
        .map_err(failed)?;
    props.is_master_admin = is_master_admin;
    if deps.billing_enabled {
        props.current_plan = plan_id.and_then(|id| plan_of(deps, id.trim()));
        props.is_subscription_unpaid = [plan_status, metered_status]
            .iter()
            .any(|status| !ou_billing::is_subscription_active(status.as_deref()));
    }
    if is_master_admin {
        return Ok(props);
    }
    if props.tenant_access(&project).is_none() {
        return Err(CannotAct::Refused(ACTOR_NOT_MEMBER_MESSAGE));
    }
    let Some(monitor_table) = find_table("Monitor") else {
        return Err(HandlerError::Failed("Monitor table missing from schema.".to_string()).into());
    };
    let held = RbacEngine::held_permissions_for(&props, Some(&project));
    let may_edit = deps.service.rbac().check_table_permission(
        monitor_table,
        &props,
        DatabaseRequestType::Update,
        &held,
    );
    match may_edit {
        Ok(()) => Ok(props),
        Err(error) if error.is_refusal() => {
            Err(CannotAct::Refused(ACTOR_CANNOT_EDIT_MONITORS_MESSAGE))
        }
        Err(error) => Err(failed(error).into()),
    }
}

/// The plan whose price is `plan_id`, of those the server's settings define.
fn plan_of(deps: &ExecutorDeps, plan_id: &str) -> Option<PlanType> {
    let plans = SubscriptionPlans::from_settings(|name| deps.env.get_non_empty(name));
    plans
        .by_id(plan_id)
        .and_then(|plan| PlanType::parse(plan.name()))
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
        Err(err) if err.is_refusal() => Ok(false),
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

/// What the line of a monitor says that was not changed, and why. A refusal would be the same
/// again, so the monitor is left out; one that failed for anything else is tried again by Retry.
pub(super) fn left_out_or_failed(error: &DbError) -> (&'static str, String) {
    if error.is_refusal() {
        let reason = match error {
            DbError::DatabaseRefusal(_) => {
                tracing::error!(%error, "a monitor could not be moved to another template");
                MONITOR_NOT_CHANGED_MESSAGE.to_string()
            }
            _ => error.to_string(),
        };
        return ("skipped", reason);
    }
    let reason = match error {
        DbError::Database(_) | DbError::QueryTimeout(_) => {
            tracing::error!(%error, "a monitor could not be moved to another template");
            MONITOR_NOT_CHANGED_MESSAGE.to_string()
        }
        _ => error.to_string(),
    };
    ("failed", reason)
}
