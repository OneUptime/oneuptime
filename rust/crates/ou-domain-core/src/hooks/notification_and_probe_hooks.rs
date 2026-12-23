//! Additional model hooks registered in `ou-domain-core` via `register_additional`:
//!
//! 1. [`UserNotificationRuleAdminEmailHooks`] (`A5-T2-01`): sends the owner security-alert
//!    email (`SimpleMessage.hbs`) once per affected rule owner per request whenever an admin
//!    creates, updates, or deletes another user's `UserNotificationRule`, matching Node's
//!    `UserNotificationRuleAdminService.notifyOwnerOfAdminChange`.
//! 2. [`MonitorProbeTieFollowUpHooks`] (`A5-T2-10`): re-evaluates automatic `Monitor.networkDeviceId`
//!    ties (`MonitorTieOnProbeChange.followProbesOf`) on `MonitorProbe` create, update
//!    (`probeId` change), and delete.

use super::*;
use crate::monitors_probes::global_probe_follow_up::follow_probes_of_monitors_for_hooks;
use ou_auth::account_mail::PRODUCT_NAME;
use ou_markdown::escape::safe_html_escape;
use ou_model_hooks::DashboardUrl;
use ou_notifications::email_service::OutgoingEmail;
use ou_notifications::email_templates::EmailEnvelope;
use sqlx::Row as _;

/// Dashboard route segment for the user's on-call notification rules page
/// (`ON_CALL_RULES_PAGE_PATH`).
const ON_CALL_RULES_PAGE_PATH: &str = "on-call-rules";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuleAdminEmailAction {
    Create,
    Update,
    Delete,
}

impl RuleAdminEmailAction {
    fn verb(self) -> &'static str {
        match self {
            Self::Create => "added",
            Self::Update => "changed",
            Self::Delete => "deleted",
        }
    }
}

struct RuleSnapshot {
    id: Uuid,
    owner_user_id: Uuid,
    project_id: Option<Uuid>,
}

struct RuleAdminEmailCarry {
    rows: Vec<RuleSnapshot>,
}

/// Sends owner security-alert emails when an admin creates, updates, or deletes
/// another user's `UserNotificationRule` (`UserNotificationRuleAdminService.notifyOwnerOfAdminChange`).
#[derive(Debug, Clone, Default)]
pub struct UserNotificationRuleAdminEmailHooks {
    mail: Option<Arc<MailService>>,
}

impl UserNotificationRuleAdminEmailHooks {
    /// Creates hooks that send via `mail` instead of process environment settings (useful in tests).
    pub fn with_mail_service(mail: Arc<MailService>) -> Self {
        Self { mail: Some(mail) }
    }

    fn resolve_mail_service(
        &self,
        service: &PgService,
        env: &EnvSource,
        home_url: &str,
    ) -> Option<Arc<MailService>> {
        match &self.mail {
            Some(mail) => Some(Arc::clone(mail)),
            None => Some(build_hook_mail_service(
                service.primary_pool()?,
                service.encryption_secret(),
                service.rbac().is_billing_enabled,
                env,
                home_url,
            )),
        }
    }

    async fn notify_owners_of_admin_change(
        &self,
        service: &PgService,
        action: RuleAdminEmailAction,
        actor_user_id: Option<Uuid>,
        affected: &[(Uuid, Option<Uuid>)],
    ) {
        let Some(actor_id) = actor_user_id else {
            return;
        };
        let Some(pool) = service.primary_pool() else {
            return;
        };

        // Deduplicate by (owner_user_id, project_id) — at most one email per owner per request.
        let mut seen: HashSet<(Uuid, Option<Uuid>)> = HashSet::new();
        let targets: Vec<(Uuid, Option<Uuid>)> = affected
            .iter()
            .copied()
            .filter(|&(owner_id, _)| owner_id != actor_id)
            .filter(|pair| seen.insert(*pair))
            .collect();
        if targets.is_empty() {
            return;
        }

        let env = EnvSource::from_process_env().unwrap_or_default();
        let home_url = hook_home_url(&env);
        let dashboard_url = DashboardUrl::from_env(&env);
        let Some(mail) = self.resolve_mail_service(service, &env, &home_url) else {
            return;
        };

        let actor_description = describe_actor(pool, actor_id).await;

        for (owner_id, project_id) in targets {
            let Some(owner_email) = load_user_email(pool, owner_id).await else {
                continue;
            };
            let project_name = match project_id {
                Some(pid) => load_project_name(pool, pid)
                    .await
                    .unwrap_or_else(|| "your project".to_string()),
                None => "your project".to_string(),
            };
            let settings_link = project_id
                .map(|pid| {
                    dashboard_url
                        .add_route(&format!("/{pid}/user-settings/{ON_CALL_RULES_PAGE_PATH}"))
                })
                .unwrap_or_default();

            let (subject, message) = build_admin_rule_change_email_content(
                action,
                &actor_description,
                &project_name,
                &settings_link,
            );

            let mut vars = Map::from_iter([
                ("homeURL".to_string(), json!(home_url)),
                ("homeUrl".to_string(), json!(home_url)),
                ("productName".to_string(), json!(PRODUCT_NAME)),
                ("subject".to_string(), json!(subject)),
                ("message".to_string(), json!(message)),
            ]);
            vars.insert("isSubjectLiteral".to_string(), Value::Bool(true));

            let outgoing = OutgoingEmail {
                to_email: owner_email,
                envelope: EmailEnvelope {
                    subject,
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_string()),
                    vars,
                    ..EmailEnvelope::default()
                },
                ..OutgoingEmail::default()
            };
            let options = EmailSendOptions {
                project_id: project_id.map(|id| id.to_string()),
                about: EmailAbout {
                    user_id: Some(owner_id.to_string()),
                    ..EmailAbout::default()
                },
                ..EmailSendOptions::default()
            };
            if let Err(err) = mail.send(&outgoing, &options).await {
                tracing::error!(
                    owner_user_id = %owner_id,
                    actor_user_id = %actor_id,
                    error = %err,
                    "Failed to send admin notification rule change security alert email"
                );
            }
        }
    }
}

/// Builds exact subject and HTML message matching
/// `UserNotificationRuleAdminService.notifyOwnerOfAdminChange`.
pub(crate) fn build_admin_rule_change_email_content(
    action: RuleAdminEmailAction,
    actor_description: &str,
    project_name: &str,
    settings_link: &str,
) -> (String, String) {
    let verb = action.verb();
    let subject = format!("Your on-call notification rules were {verb} by an administrator");
    let product_name = safe_html_escape(PRODUCT_NAME);
    let consequence = if action == RuleAdminEmailAction::Delete {
        format!(
            "Your notification rules decide how {product_name} reaches you when you are paged. With them removed you may no longer be notified when you are on call, so add new rules if this was not what you expected, and tell your Project Owners."
        )
    } else {
        format!(
            "Your notification rules decide how {product_name} reaches you when you are paged. If you were not expecting this change, review your rules now and tell your Project Owners."
        )
    };
    let link_html = if settings_link.is_empty() {
        String::new()
    } else {
        format!(
            "<br/><br/><a href=\"{}\">Review your notification rules</a>",
            safe_html_escape(settings_link)
        )
    };
    let message = format!(
        "{} {verb} your on-call notification rules in {}.<br/><br/>{consequence}{link_html}",
        safe_html_escape(actor_description),
        safe_html_escape(project_name)
    );
    (subject, message)
}

async fn load_user_email(pool: &PgPool, user_id: Uuid) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .map(|e| e.trim().to_string())
    .filter(|e| !e.is_empty())
}

async fn describe_actor(pool: &PgPool, actor_id: Uuid) -> String {
    let row = sqlx::query(
        r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(actor_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    match row {
        Some(r) => {
            let name = r
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "A Project Admin".to_string());
            let email = r
                .try_get::<Option<String>, _>("email")
                .ok()
                .flatten()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| actor_id.to_string());
            format!("{name} ({email})")
        }
        None => format!("A Project Admin ({actor_id})"),
    }
}

async fn load_project_name(pool: &PgPool, project_id: Uuid) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
}

fn uuid_from_row_col(row: &PgRow, col: &str) -> Option<Uuid> {
    row.get(col)
        .and_then(relation_id::read)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

fn collect_rule_snapshots(rows: &[PgRow]) -> Vec<RuleSnapshot> {
    rows.iter()
        .filter_map(|row| {
            Some(RuleSnapshot {
                id: uuid_from_row_col(row, "_id")?,
                owner_user_id: uuid_from_row_col(row, "userId")?,
                project_id: uuid_from_row_col(row, "projectId"),
            })
        })
        .collect()
}

fn uuid_from_opt_str(val: Option<&str>) -> Option<Uuid> {
    val.and_then(|s| Uuid::parse_str(s.trim()).ok())
}

#[async_trait]
impl ModelHooks for UserNotificationRuleAdminEmailHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(owner_id) = uuid_from_row_col(&created, "userId") {
            let project_id = uuid_from_row_col(&created, "projectId")
                .or_else(|| uuid_from_opt_str(on_create.create_by.props.tenant_id.as_deref()));
            let actor_id = uuid_from_opt_str(on_create.create_by.props.user_id.as_deref());
            self.notify_owners_of_admin_change(
                ctx.service,
                RuleAdminEmailAction::Create,
                actor_id,
                &[(owner_id, project_id)],
            )
            .await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.user_id.is_none() {
            return Ok(OnUpdate::new(update_by));
        }
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("userId".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        let matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let rows = collect_rule_snapshots(&matched);
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(RuleAdminEmailCarry { rows }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<RuleAdminEmailCarry>() else {
            return Ok(());
        };
        let fallback_pid = uuid_from_opt_str(on_update.update_by.props.tenant_id.as_deref());
        let actor_id = uuid_from_opt_str(on_update.update_by.props.user_id.as_deref());
        let written: HashSet<Uuid> = updated_ids.iter().copied().collect();
        let affected: Vec<(Uuid, Option<Uuid>)> = carry
            .rows
            .iter()
            .filter(|r| written.contains(&r.id))
            .map(|r| (r.owner_user_id, r.project_id.or(fallback_pid)))
            .collect();
        if !affected.is_empty() {
            self.notify_owners_of_admin_change(
                ctx.service,
                RuleAdminEmailAction::Update,
                actor_id,
                &affected,
            )
            .await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.user_id.is_none() {
            return Ok(OnDelete::new(delete_by));
        }
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("userId".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        let matched = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let rows = collect_rule_snapshots(&matched);
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RuleAdminEmailCarry { rows }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.notify_deleted(ctx, on_delete, deleted_ids).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.notify_deleted(ctx, on_delete, deleted_ids).await;
        Ok(())
    }
}

impl UserNotificationRuleAdminEmailHooks {
    async fn notify_deleted(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) {
        let Some(carry) = on_delete.carry_forward.take::<RuleAdminEmailCarry>() else {
            return;
        };
        let fallback_pid = uuid_from_opt_str(on_delete.delete_by.props.tenant_id.as_deref());
        let actor_id = uuid_from_opt_str(on_delete.delete_by.props.user_id.as_deref());
        let written: HashSet<Uuid> = deleted_ids.iter().copied().collect();
        let affected: Vec<(Uuid, Option<Uuid>)> = carry
            .rows
            .iter()
            .filter(|r| written.contains(&r.id))
            .map(|r| (r.owner_user_id, r.project_id.or(fallback_pid)))
            .collect();
        if !affected.is_empty() {
            self.notify_owners_of_admin_change(
                ctx.service,
                RuleAdminEmailAction::Delete,
                actor_id,
                &affected,
            )
            .await;
        }
    }
}

// ============================================================================
// MonitorProbeTieFollowUpHooks (`A5-T2-10`)
// ============================================================================

struct MonitorProbeTieUpdateCarry {
    /// `(monitor_probe_id, monitor_id, old_probe_id, old_is_enabled)` captured before update.
    rows: Vec<(Uuid, Uuid, Option<Uuid>, Option<bool>)>,
}

struct MonitorProbeTieDeleteCarry {
    /// `(monitor_probe_id, monitor_id)` captured before delete.
    rows: Vec<(Uuid, Uuid)>,
}

/// Runs `MonitorTieOnProbeChange.followProbesOf` after `MonitorProbe` creates,
/// `probeId` updates, and deletes (`MonitorProbeService.ts:2068-2441`, `A5-T2-10`).
#[derive(Debug, Clone, Default)]
pub struct MonitorProbeTieFollowUpHooks;

#[async_trait]
impl ModelHooks for MonitorProbeTieFollowUpHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let created_with_monitor = on_create.create_by.props.is_root
            && on_create
                .create_by
                .misc_data_props
                .get("isCreatedWithItsMonitor")
                == Some(&Value::Bool(true));
        if !created_with_monitor {
            if let (Some(pool), Some(monitor_id)) = (
                ctx.service.primary_pool(),
                uuid_from_row_col(&created, "monitorId"),
            ) {
                follow_probes_of_monitors_for_hooks(pool, &[monitor_id]).await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_probe =
            update_by.data.contains_key("probeId") || update_by.data.contains_key("probe");
        let touches_enabled = update_by.data.contains_key("isEnabled");
        if !touches_probe && !touches_enabled {
            return Ok(OnUpdate::new(update_by));
        }
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("monitorId".to_string(), Value::Bool(true));
        select.insert("probeId".to_string(), Value::Bool(true));
        select.insert("isEnabled".to_string(), Value::Bool(true));
        let matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let rows: Vec<(Uuid, Uuid, Option<Uuid>, Option<bool>)> = matched
            .iter()
            .filter_map(|row| {
                Some((
                    uuid_from_row_col(row, "_id")?,
                    uuid_from_row_col(row, "monitorId")?,
                    uuid_from_row_col(row, "probeId"),
                    row.get("isEnabled").and_then(Value::as_bool),
                ))
            })
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(MonitorProbeTieUpdateCarry { rows }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = ctx.service.primary_pool() else {
            return Ok(());
        };
        let Some(carry) = on_update
            .carry_forward
            .take::<MonitorProbeTieUpdateCarry>()
        else {
            return Ok(());
        };
        let touches_probe = on_update.update_by.data.contains_key("probeId")
            || on_update.update_by.data.contains_key("probe");
        let new_probe_id = on_update
            .update_by
            .data
            .get("probeId")
            .or_else(|| on_update.update_by.data.get("probe"))
            .and_then(relation_id::read)
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let touches_enabled = on_update.update_by.data.contains_key("isEnabled");
        let new_is_enabled = on_update
            .update_by
            .data
            .get("isEnabled")
            .and_then(Value::as_bool);
        let written: HashSet<Uuid> = updated_ids.iter().copied().collect();
        let monitor_ids: Vec<Uuid> = carry
            .rows
            .iter()
            .filter(|(id, _, old_probe, old_enabled)| {
                written.contains(id)
                    && ((touches_probe && *old_probe != new_probe_id)
                        || (touches_enabled && *old_enabled != new_is_enabled))
            })
            .map(|(_, monitor_id, _, _)| *monitor_id)
            .collect();
        if !monitor_ids.is_empty() {
            follow_probes_of_monitors_for_hooks(pool, &monitor_ids).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("monitorId".to_string(), Value::Bool(true));
        let matched = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let rows: Vec<(Uuid, Uuid)> = matched
            .iter()
            .filter_map(|row| {
                Some((
                    uuid_from_row_col(row, "_id")?,
                    uuid_from_row_col(row, "monitorId")?,
                ))
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(MonitorProbeTieDeleteCarry { rows }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        run_tie_follow_up_on_delete(ctx, on_delete, deleted_ids).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        run_tie_follow_up_on_delete(ctx, on_delete, deleted_ids).await;
        Ok(())
    }
}

async fn run_tie_follow_up_on_delete(
    ctx: HookContext<'_>,
    on_delete: &mut OnDelete,
    deleted_ids: &[Uuid],
) {
    let Some(pool) = ctx.service.primary_pool() else {
        return;
    };
    let Some(carry) = on_delete
        .carry_forward
        .take::<MonitorProbeTieDeleteCarry>()
    else {
        return;
    };
    let written: HashSet<Uuid> = deleted_ids.iter().copied().collect();
    let monitor_ids: Vec<Uuid> = carry
        .rows
        .iter()
        .filter(|(id, _)| written.contains(id))
        .map(|(_, monitor_id)| *monitor_id)
        .collect();
    if !monitor_ids.is_empty() {
        follow_probes_of_monitors_for_hooks(pool, &monitor_ids).await;
    }
}
